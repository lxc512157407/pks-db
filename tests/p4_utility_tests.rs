#![allow(clippy::unnecessary_get_then_check)]
// 第10轮 - P4 工具函数和集成测试
//
// 测试覆盖范围：
// - storage/pks_backend/serialize.rs  序列化/反序列化
// - storage/pks_backend/utils/       过滤、投影、更新工具函数
// - storage/value_compress.rs         值压缩/解压
// - storage/tiered_store/             分层存储配置、LRU、降级/晋升
// - executor/utils.rs                 过滤条件解析、复合查询检测
// - executor/backup_ops.rs            备份/恢复二进制格式

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest, FilterOp, UpdateOperation};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::columnar_store::{ColumnBlock, ColumnValue};
use pks_db::storage::pax_compress::CompressConfig;
use pks_db::storage::pks_backend::serialize::{
    deserialize_row_from_bytes, deserialize_row_json, row_to_json_bytes,
};
use pks_db::storage::pks_backend::utils::{
    apply_update_operation_to_value, eval_filter_op, filter_rows, parse_snapshot_key,
    project_fields, values_to_compact,
};
use pks_db::storage::pks_backend::{CompactValue, Row, SmallStr, StorageBackend};
use pks_db::storage::tiered_store::{
    config::{Tier, TieredConfig, TieredStats},
    estimate_blocks_size,
    store::TieredStore,
    warm_block::WarmBlock,
};
use pks_db::storage::value_compress;

use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tempfile::TempDir;

// ========================================================================
// 辅助函数
// ========================================================================

fn make_row(key: i64, fields: Vec<(&str, CompactValue)>) -> Row {
    let field_names: Vec<String> = fields.iter().map(|(n, _)| n.to_string()).collect();
    let values: smallvec::SmallVec<[CompactValue; 8]> =
        fields.into_iter().map(|(_, v)| v).collect();
    Row {
        key,
        field_names: Arc::new(field_names),
        values,
        system_values: std::collections::HashMap::new(),
    }
}

fn make_column(values: Vec<ColumnValue>) -> ColumnBlock {
    ColumnBlock::from_values(values)
}

fn small_str(s: &str) -> CompactValue {
    CompactValue::SmallStr(SmallStr::new(s).unwrap())
}

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
    DsqpExecutor::new(storage)
}

// ========================================================================
// 1. 序列化模块测试 (serialize.rs)
// ========================================================================

#[cfg(test)]
mod serialize_tests {
    use super::*;

    #[test]
    fn test_deserialize_new_format() {
        let json_bytes = json!({
            "key": 42,
            "field_names": ["name", "age"],
            "values": ["Alice", 30]
        })
        .to_string()
        .into_bytes();

        let row = deserialize_row_json(&json_bytes).expect("应成功反序列化新格式");
        assert_eq!(row.key, 42);
        assert_eq!(row.field_names.len(), 2);
        assert_eq!(row.values.len(), 2);
        assert_eq!(row.get("name").unwrap().as_str(), Some("Alice"));
        assert_eq!(row.get("age").unwrap().as_i64(), Some(30));
    }

    #[test]
    fn test_deserialize_old_format() {
        let json_bytes = json!({
            "key": 1,
            "values": {"name": "Bob", "score": 95}
        })
        .to_string()
        .into_bytes();

        let row = deserialize_row_json(&json_bytes).expect("应成功反序列化旧格式");
        assert_eq!(row.key, 1);
        assert_eq!(row.field_names.len(), 2);
        assert_eq!(row.field_names[0], "name");
        assert_eq!(row.field_names[1], "score");
        assert_eq!(row.get("name").unwrap().as_str(), Some("Bob"));
    }

    #[test]
    fn test_deserialize_invalid_json_returns_none() {
        let bad_bytes = b"not json at all";
        let result = deserialize_row_json(bad_bytes);
        assert!(result.is_none(), "非法 JSON 应返回 None");
    }

    #[test]
    fn test_deserialize_missing_key_returns_none() {
        let no_key = json!({"values": [1, 2]}).to_string().into_bytes();
        let result = deserialize_row_json(&no_key);
        assert!(result.is_none(), "缺少 key 字段应返回 None");
    }

    #[test]
    fn test_row_to_json_roundtrip() {
        let row = make_row(
            10,
            vec![
                ("city", small_str("Beijing")),
                ("pop", CompactValue::I64(2100)),
            ],
        );
        let bytes = row_to_json_bytes(&row);
        assert!(!bytes.is_empty(), "序列化结果不应为空");

        let restored = deserialize_row_json(&bytes).expect("应能反序列化回来");
        assert_eq!(restored.key, 10);
        assert_eq!(restored.get("city").unwrap().as_str(), Some("Beijing"));
        assert_eq!(restored.get("pop").unwrap().as_i64(), Some(2100));
    }

    #[test]
    fn test_row_to_json_null_value() {
        let row = make_row(5, vec![("field", CompactValue::Null)]);
        let bytes = row_to_json_bytes(&row);
        let restored = deserialize_row_json(&bytes).expect("应成功");
        assert_eq!(restored.key, 5);
        assert!(restored.get("field").unwrap().is_null());
    }

    #[test]
    fn test_deserialize_row_from_bytes_empty_data() {
        let row = deserialize_row_from_bytes(1, &[]);
        assert_eq!(row.key, 1);
        assert!(row.values.is_empty(), "空数据应得到空 values");
    }
}

// ========================================================================
// 2. 值压缩模块测试 (value_compress.rs)
// ========================================================================

#[cfg(test)]
mod value_compress_tests {
    use super::*;

    #[test]
    fn test_compress_below_threshold_not_compressed() {
        let small = vec![0u8; 50];
        let result = value_compress::compress(&small);
        assert_eq!(result, small, "低于阈值的数据不应被压缩");
        assert!(!value_compress::is_compressed(&result));
    }

    #[test]
    fn test_compress_repetitive_data_roundtrip() {
        let data = vec![b'A'; 500];
        let compressed = value_compress::compress(&data);
        assert!(compressed.len() < data.len(), "重复数据应被压缩");
        assert!(value_compress::is_compressed(&compressed));

        let decompressed = value_compress::decompress(&compressed).expect("解压应成功");
        assert_eq!(decompressed, data, "解压后数据应与原始一致");
    }

    #[test]
    fn test_decompress_uncompressed_data() {
        let raw = b"this is plain text not compressed";
        let result = value_compress::decompress(raw).expect("非压缩数据应返回 Some");
        assert_eq!(result, raw.to_vec());
    }

    #[test]
    fn test_decompress_empty_data() {
        let result = value_compress::decompress(b"").expect("空数据应返回 Some(空)");
        assert!(result.is_empty());
    }

    #[test]
    fn test_is_compressed_with_magic_byte() {
        let mut data = vec![value_compress::COMPRESS_MAGIC, 1, 2, 3];
        assert!(value_compress::is_compressed(&data));

        data[0] = 0x00;
        assert!(!value_compress::is_compressed(&data));
    }

    #[test]
    fn test_is_compressed_empty() {
        assert!(!value_compress::is_compressed(&[]));
    }

    #[test]
    fn test_compress_large_json_like_data() {
        let mut data = String::from("{");
        for i in 0..100 {
            data.push_str(&format!(
                r#""field_{i}": "value_{i}", "nested_{i}": {{"a": 1, "b": 2}},"#,
                i = i
            ));
        }
        data.push_str(r#""done": true}"#);
        let bytes = data.into_bytes();

        let compressed = value_compress::compress(&bytes);
        assert!(compressed.len() < bytes.len(), "大型 JSON 文档应被有效压缩");

        let decompressed = value_compress::decompress(&compressed).expect("解压应成功");
        assert_eq!(decompressed, bytes);
    }

    #[test]
    fn test_decompress_corrupted_compressed_data() {
        let mut bad = vec![value_compress::COMPRESS_MAGIC];
        bad.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
        let result = value_compress::decompress(&bad);
        assert!(result.is_none(), "损坏的压缩数据应返回 None");
    }
}

// ========================================================================
// 3. 存储后端工具函数测试 (pks_backend/utils/)
// ========================================================================

#[cfg(test)]
mod storage_utils_tests {
    use super::*;

    // ---- eval_filter_op 测试 ----

    #[test]
    fn test_eval_filter_eq() {
        let v = CompactValue::I64(42);
        let op = FilterOp::Eq(json!(42));
        assert!(eval_filter_op(&v, &op), "I64(42) 应等于 json!(42)");

        let op_ne = FilterOp::Eq(json!(99));
        assert!(!eval_filter_op(&v, &op_ne), "I64(42) 不应等于 json!(99)");
    }

    #[test]
    fn test_eval_filter_gt_lt() {
        let v = CompactValue::I64(50);
        assert!(eval_filter_op(&v, &FilterOp::Gt(30.0)));
        assert!(!eval_filter_op(&v, &FilterOp::Gt(50.0)));
        assert!(eval_filter_op(&v, &FilterOp::Lt(100.0)));
        assert!(!eval_filter_op(&v, &FilterOp::Lt(50.0)));
        assert!(eval_filter_op(&v, &FilterOp::Gte(50.0)));
        assert!(eval_filter_op(&v, &FilterOp::Lte(50.0)));
    }

    #[test]
    fn test_eval_filter_in_nin() {
        let v = small_str("active");
        let in_op = FilterOp::In(vec![json!("active"), json!("pending")]);
        assert!(eval_filter_op(&v, &in_op));

        let nin_op = FilterOp::Nin(vec![json!("deleted")]);
        assert!(eval_filter_op(&v, &nin_op));

        let nin_op2 = FilterOp::Nin(vec![json!("active"), json!("deleted")]);
        assert!(!eval_filter_op(&v, &nin_op2));
    }

    #[test]
    fn test_eval_filter_like() {
        let v = small_str("hello world");
        assert!(eval_filter_op(&v, &FilterOp::Like("hello%".to_string())));
        assert!(eval_filter_op(&v, &FilterOp::Like("%world".to_string())));
        assert!(eval_filter_op(&v, &FilterOp::Like("%lo wo%".to_string())));
        assert!(!eval_filter_op(&v, &FilterOp::Like("xyz%".to_string())));
    }

    #[test]
    fn test_eval_filter_is_null() {
        let v_null = CompactValue::Null;
        assert!(eval_filter_op(&v_null, &FilterOp::IsNull(true)));
        assert!(!eval_filter_op(&v_null, &FilterOp::IsNull(false)));

        let v_str = small_str("not null");
        assert!(!eval_filter_op(&v_str, &FilterOp::IsNull(true)));
        assert!(eval_filter_op(&v_str, &FilterOp::IsNull(false)));
    }

    #[test]
    fn test_eval_filter_between() {
        let v = CompactValue::F64(5.5);
        assert!(eval_filter_op(&v, &FilterOp::Between(1.0, 10.0)));
        assert!(eval_filter_op(&v, &FilterOp::Between(5.5, 5.5)));
        assert!(!eval_filter_op(&v, &FilterOp::Between(6.0, 10.0)));
    }

    #[test]
    fn test_eval_filter_contains() {
        let v = small_str("the quick brown fox");
        assert!(eval_filter_op(&v, &FilterOp::Contains("quick".to_string())));
        assert!(eval_filter_op(&v, &FilterOp::Contains("brown".to_string())));
        assert!(!eval_filter_op(&v, &FilterOp::Contains("lazy".to_string())));
    }

    #[test]
    fn test_eval_filter_type() {
        assert!(eval_filter_op(
            &small_str("text"),
            &FilterOp::Type("string".to_string())
        ));
        assert!(!eval_filter_op(
            &small_str("text"),
            &FilterOp::Type("number".to_string())
        ));
        assert!(eval_filter_op(
            &CompactValue::I64(1),
            &FilterOp::Type("number".to_string())
        ));
        assert!(eval_filter_op(
            &CompactValue::Bool(true),
            &FilterOp::Type("bool".to_string())
        ));
        assert!(eval_filter_op(
            &CompactValue::Null,
            &FilterOp::Type("null".to_string())
        ));
    }

    #[test]
    fn test_eval_filter_ne() {
        let v = CompactValue::I64(10);
        assert!(eval_filter_op(&v, &FilterOp::Ne(json!(20))));
        assert!(!eval_filter_op(&v, &FilterOp::Ne(json!(10))));
    }

    #[test]
    fn test_eval_filter_exists() {
        assert!(eval_filter_op(&CompactValue::Null, &FilterOp::Exists(true)));
        assert!(eval_filter_op(
            &CompactValue::I64(1),
            &FilterOp::Exists(true)
        ));
        assert!(eval_filter_op(
            &CompactValue::Null,
            &FilterOp::Exists(false)
        ));
        assert!(!eval_filter_op(
            &CompactValue::I64(1),
            &FilterOp::Exists(false)
        ));
    }

    #[test]
    fn test_eval_filter_not_like() {
        let v = small_str("hello");
        assert!(eval_filter_op(&v, &FilterOp::NotLike("xyz%".to_string())));
        assert!(!eval_filter_op(&v, &FilterOp::NotLike("hel%".to_string())));
    }

    // ---- filter_rows 测试 ----

    #[test]
    fn test_filter_rows_empty_filters() {
        let rows = vec![
            make_row(1, vec![("name", small_str("Alice"))]),
            make_row(2, vec![("name", small_str("Bob"))]),
        ];
        let empty: HashMap<String, Value> = HashMap::new();
        let result = filter_rows(rows, &empty);
        assert_eq!(result.len(), 2, "空过滤条件应返回所有行");
    }

    #[test]
    fn test_filter_rows_eq_filter() {
        let rows = vec![
            make_row(
                1,
                vec![("name", small_str("Alice")), ("age", CompactValue::I64(30))],
            ),
            make_row(
                2,
                vec![("name", small_str("Bob")), ("age", CompactValue::I64(25))],
            ),
            make_row(
                3,
                vec![("name", small_str("Alice")), ("age", CompactValue::I64(35))],
            ),
        ];
        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!("Alice"));

        let result = filter_rows(rows, &filters);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].key, 1);
        assert_eq!(result[1].key, 3);
    }

    #[test]
    fn test_filter_rows_range_filter() {
        let rows = vec![
            make_row(1, vec![("score", CompactValue::I64(60))]),
            make_row(2, vec![("score", CompactValue::I64(80))]),
            make_row(3, vec![("score", CompactValue::I64(95))]),
        ];
        let mut filters = HashMap::new();
        filters.insert("score".to_string(), json!({"$between": [70, 90]}));

        let result = filter_rows(rows, &filters);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].key, 2);
    }

    #[test]
    fn test_filter_rows_no_match() {
        let rows = vec![make_row(1, vec![("status", small_str("active"))])];
        let mut filters = HashMap::new();
        filters.insert("status".to_string(), json!("deleted"));

        let result = filter_rows(rows, &filters);
        assert!(result.is_empty(), "不匹配的行应被过滤掉");
    }

    // ---- project_fields 测试 ----

    #[test]
    fn test_project_fields_subset() {
        let rows = vec![make_row(
            1,
            vec![
                ("name", small_str("Alice")),
                ("age", CompactValue::I64(30)),
                ("email", small_str("alice@test.com")),
            ],
        )];
        let mut fields = HashMap::new();
        fields.insert(
            "users".to_string(),
            vec!["name".to_string(), "email".to_string()],
        );

        let result = project_fields(rows, &fields, "users");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].field_names.len(), 2);
        assert!(result[0].get("name").is_some());
        assert!(result[0].get("email").is_some());
        assert!(!result[0].get("age").is_some(), "未投影的字段应被移除");
    }

    #[test]
    fn test_project_fields_empty_list() {
        let rows = vec![make_row(1, vec![("name", small_str("Alice"))])];
        let mut fields = HashMap::new();
        fields.insert("users".to_string(), vec![]);

        let result = project_fields(rows, &fields, "users");
        assert_eq!(result.len(), 1, "空投影列表应返回原始行");
    }

    #[test]
    fn test_project_fields_no_matching_table() {
        let rows = vec![make_row(1, vec![("name", small_str("Alice"))])];
        let fields: HashMap<String, Vec<String>> = HashMap::new();

        let result = project_fields(rows, &fields, "users");
        assert_eq!(result.len(), 1, "无匹配表名应返回原始行");
    }

    // ---- values_to_compact 测试 ----

    #[test]
    fn test_values_to_compact_basic() {
        let mut values = HashMap::new();
        values.insert("name".to_string(), json!("Alice"));
        values.insert("age".to_string(), json!(30));

        let field_names = vec!["name".to_string(), "age".to_string()];
        let result = values_to_compact(&values, &field_names);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].as_str(), Some("Alice"));
        assert_eq!(result[1].as_i64(), Some(30));
    }

    #[test]
    fn test_values_to_compact_missing_field() {
        let values: HashMap<String, Value> = HashMap::new();
        let field_names = vec!["missing".to_string()];
        let result = values_to_compact(&values, &field_names);
        assert_eq!(result.len(), 1);
        assert!(result[0].is_null(), "缺失字段应为 Null");
    }

    #[test]
    fn test_values_to_compact_empty_fields() {
        let values: HashMap<String, Value> = HashMap::new();
        let field_names: Vec<String> = vec![];
        let result = values_to_compact(&values, &field_names);
        assert!(result.is_empty(), "空字段列表应返回空数组");
    }

    // ---- apply_update_operation_to_value 测试 ----

    #[test]
    fn test_update_set() {
        let mut val = CompactValue::I64(10);
        apply_update_operation_to_value(&mut val, &UpdateOperation::Set(json!(42))).unwrap();
        assert_eq!(val.as_i64(), Some(42));
    }

    #[test]
    fn test_update_unset() {
        let mut val = CompactValue::I64(10);
        apply_update_operation_to_value(&mut val, &UpdateOperation::Unset).unwrap();
        assert!(val.is_null());
    }

    #[test]
    fn test_update_add() {
        let mut val = CompactValue::I64(10);
        apply_update_operation_to_value(&mut val, &UpdateOperation::Add(5.0)).unwrap();
        assert_eq!(val.as_f64(), Some(15.0));
    }

    #[test]
    fn test_update_sub() {
        let mut val = CompactValue::F64(20.0);
        apply_update_operation_to_value(&mut val, &UpdateOperation::Sub(8.0)).unwrap();
        assert_eq!(val.as_f64(), Some(12.0));
    }

    #[test]
    fn test_update_sub_underflow() {
        let mut val = CompactValue::I64(5);
        let result = apply_update_operation_to_value(&mut val, &UpdateOperation::Sub(10.0));
        let err = result.expect_err("减法结果为负应返回错误");
        assert!(
            err.to_string().contains("must not be negative"),
            "减法负结果应返回明确错误，实际为 {err}"
        );
    }

    #[test]
    fn test_update_mul() {
        let mut val = CompactValue::I64(3);
        apply_update_operation_to_value(&mut val, &UpdateOperation::Mul(4.0)).unwrap();
        assert_eq!(val.as_f64(), Some(12.0));
    }

    #[test]
    fn test_update_div() {
        let mut val = CompactValue::I64(20);
        apply_update_operation_to_value(&mut val, &UpdateOperation::Div(4.0)).unwrap();
        assert_eq!(val.as_f64(), Some(5.0));
    }

    #[test]
    fn test_update_div_by_zero() {
        let mut val = CompactValue::I64(10);
        let result = apply_update_operation_to_value(&mut val, &UpdateOperation::Div(0.0));
        assert!(result.is_err(), "除零应返回错误");
    }

    #[test]
    fn test_update_inc() {
        let mut val = CompactValue::I64(99);
        apply_update_operation_to_value(&mut val, &UpdateOperation::Inc).unwrap();
        assert_eq!(val.as_f64(), Some(100.0));
    }

    #[test]
    fn test_update_dec() {
        let mut val = CompactValue::F64(1.0);
        apply_update_operation_to_value(&mut val, &UpdateOperation::Dec).unwrap();
        assert_eq!(val.as_f64(), Some(0.0));
    }

    #[test]
    fn test_update_dec_underflow() {
        let mut val = CompactValue::I64(0);
        let result = apply_update_operation_to_value(&mut val, &UpdateOperation::Dec);
        let err = result.expect_err("减至负数应返回错误");
        assert!(
            err.to_string().contains("must not be negative"),
            "Dec 负结果应返回明确错误，实际为 {err}"
        );
    }

    #[test]
    fn test_update_on_null_value() {
        let mut val = CompactValue::Null;
        let result = apply_update_operation_to_value(&mut val, &UpdateOperation::Add(1.0));
        assert!(result.is_err(), "对 Null 执行算术操作应返回错误");
    }

    // ---- parse_snapshot_key 测试 ----

    #[test]
    fn test_parse_snapshot_key_valid() {
        let (table, key) = parse_snapshot_key("users:42");
        assert_eq!(table, "users");
        assert_eq!(key, 42);
    }

    #[test]
    fn test_parse_snapshot_key_negative() {
        let (table, key) = parse_snapshot_key("orders:-5");
        assert_eq!(table, "orders");
        assert_eq!(key, -5);
    }

    #[test]
    fn test_parse_snapshot_key_invalid_format() {
        let (table, key) = parse_snapshot_key("no_colon");
        assert_eq!(table, "");
        assert_eq!(key, 0);
    }

    #[test]
    fn test_parse_snapshot_key_non_numeric() {
        let (table, key) = parse_snapshot_key("table:abc");
        assert_eq!(table, "");
        assert_eq!(key, 0);
    }

    #[test]
    fn test_parse_snapshot_key_empty() {
        let (table, key) = parse_snapshot_key("");
        assert_eq!(table, "");
        assert_eq!(key, 0);
    }
}

// ========================================================================
// 4. 分层存储测试 (tiered_store/)
// ========================================================================

#[cfg(test)]
mod tiered_store_tests {
    use super::*;

    #[test]
    fn test_config_default_values() {
        let cfg = TieredConfig::default();
        assert_eq!(cfg.hot_budget, 64 * 1024 * 1024);
        assert_eq!(cfg.warm_budget, 256 * 1024 * 1024);
    }

    #[test]
    fn test_config_embedded_preset() {
        let cfg = TieredConfig::embedded();
        assert_eq!(cfg.hot_budget, 8 * 1024 * 1024);
        assert_eq!(cfg.warm_budget, 32 * 1024 * 1024);
    }

    #[test]
    fn test_config_server_preset() {
        let cfg = TieredConfig::server();
        assert_eq!(cfg.hot_budget, 512 * 1024 * 1024);
        assert_eq!(cfg.warm_budget, 2 * 1024 * 1024 * 1024);
    }

    #[test]
    fn test_config_embedded_smaller_than_default() {
        let emb = TieredConfig::embedded();
        let def = TieredConfig::default();
        assert!(emb.hot_budget < def.hot_budget);
        assert!(emb.warm_budget < def.warm_budget);
    }

    #[test]
    fn test_tier_equality() {
        assert_eq!(Tier::Hot, Tier::Hot);
        assert_eq!(Tier::Warm, Tier::Warm);
        assert_eq!(Tier::Cold, Tier::Cold);
        assert_ne!(Tier::Hot, Tier::Cold);
        assert_ne!(Tier::Warm, Tier::Cold);
    }

    #[test]
    fn test_stats_default_is_zero() {
        let stats = TieredStats::default();
        assert_eq!(stats.hot_blocks, 0);
        assert_eq!(stats.warm_blocks, 0);
        assert_eq!(stats.cold_blocks, 0);
        assert_eq!(stats.demotions, 0);
        assert_eq!(stats.promotions, 0);
        assert_eq!(stats.evictions, 0);
        assert_eq!(stats.memory_saved, 0);
    }

    #[test]
    fn test_tiered_store_new_is_empty() {
        let store = TieredStore::new(TieredConfig::default());
        let stats = store.stats();
        assert_eq!(stats.hot_blocks, 0);
        assert_eq!(stats.warm_blocks, 0);
        assert_eq!(stats.cold_blocks, 0);
    }

    #[test]
    fn test_register_hot_and_tier_of() {
        let mut store = TieredStore::new(TieredConfig::default());
        store.register_hot(0, 100);
        store.register_hot(1, 200);

        assert_eq!(store.tier_of(0), Tier::Hot);
        assert_eq!(store.tier_of(1), Tier::Hot);
        assert_eq!(store.tier_of(999), Tier::Cold, "未注册的块应为 Cold");
    }

    #[test]
    fn test_register_hot_idempotent() {
        let mut store = TieredStore::new(TieredConfig::default());
        store.register_hot(0, 100);
        store.register_hot(0, 200);
        assert_eq!(store.stats().hot_blocks, 1);
    }

    #[test]
    fn test_hot_over_budget() {
        let config = TieredConfig {
            hot_budget: 500,
            warm_budget: 5000,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);

        store.register_hot(0, 300);
        assert!(!store.hot_over_budget());

        store.register_hot(1, 300);
        assert!(store.hot_over_budget());
    }

    #[test]
    fn test_warm_over_budget() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 1,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);

        let columns = vec![make_column(vec![ColumnValue::I64(1), ColumnValue::I64(2)])];
        store.demote_block(0, vec![1, 2], vec![false, false], 2, &columns);
        assert!(store.warm_over_budget());
    }

    #[test]
    fn test_needs_demotion_when_over_budget() {
        let config = TieredConfig {
            hot_budget: 500,
            warm_budget: 10000,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);

        store.register_hot(0, 300);
        store.register_hot(1, 300);

        let needs = store.needs_demotion();
        assert!(!needs.is_empty(), "超预算时应有块需要降级");
        assert_eq!(needs[0], 0, "最旧的块应先被选中降级");
    }

    #[test]
    fn test_needs_demotion_when_under_budget() {
        let mut store = TieredStore::new(TieredConfig::default());
        store.register_hot(0, 100);
        assert!(store.needs_demotion().is_empty());
    }

    #[test]
    fn test_demote_one() {
        let config = TieredConfig {
            hot_budget: 500,
            warm_budget: 10000,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);
        store.register_hot(0, 200);
        store.register_hot(1, 200);

        let demoted = store.demote_one();
        assert_eq!(demoted, Some(0), "最旧的块应被降级");
        assert_eq!(store.tier_of(0), Tier::Cold, "降级后簿记应移出 Hot");
        assert_eq!(store.tier_of(1), Tier::Hot);
    }

    #[test]
    fn test_demote_one_empty() {
        let mut store = TieredStore::new(TieredConfig::default());
        assert!(store.demote_one().is_none(), "空 Hot 层应返回 None");
    }

    #[test]
    fn test_demote_block_full_cycle() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 10000,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);

        store.register_hot(5, 200);
        assert_eq!(store.tier_of(5), Tier::Hot);

        let columns = vec![make_column(vec![
            ColumnValue::I64(10),
            ColumnValue::I64(20),
        ])];
        store.demote_block(5, vec![1, 2], vec![false, false], 2, &columns);

        assert_eq!(store.tier_of(5), Tier::Warm);
        assert_eq!(store.stats().demotions, 1);
    }

    #[test]
    fn test_promote_block() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 10000,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);

        let columns = vec![make_column(vec![
            ColumnValue::I64(42),
            ColumnValue::I64(99),
        ])];
        store.demote_block(3, vec![10, 20], vec![false, false], 2, &columns);
        assert_eq!(store.tier_of(3), Tier::Warm);

        let promoted = store.promote_block(3);
        assert!(promoted.is_some());
        let (decompressed, keys, _deleted, row_count) = promoted.unwrap();
        assert_eq!(keys, vec![10, 20]);
        assert_eq!(row_count, 2);
        assert_eq!(decompressed.len(), 1);
        assert_eq!(store.tier_of(3), Tier::Hot);
        assert_eq!(store.stats().promotions, 1);
    }

    #[test]
    fn test_promote_nonexistent_block() {
        let mut store = TieredStore::new(TieredConfig::default());
        assert!(store.promote_block(999).is_none());
    }

    #[test]
    fn test_evict_one() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 1,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);

        let columns = vec![make_column(vec![ColumnValue::I64(1)])];
        store.demote_block(0, vec![1], vec![false], 1, &columns);

        let evicted = store.evict_one();
        assert!(evicted.is_some());
        assert_eq!(evicted.unwrap().block_idx, 0);
        assert_eq!(store.tier_of(0), Tier::Cold);
        assert_eq!(store.stats().evictions, 1);
    }

    #[test]
    fn test_evict_one_empty() {
        let mut store = TieredStore::new(TieredConfig::default());
        assert!(store.evict_one().is_none());
    }

    #[test]
    fn test_evict_over_budget() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 1,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);

        let columns = vec![make_column(vec![ColumnValue::I64(1), ColumnValue::I64(2)])];
        store.demote_block(0, vec![1, 2], vec![false, false], 2, &columns);
        store.demote_block(1, vec![3, 4], vec![false, false], 2, &columns);

        let evicted = store.evict_over_budget();
        assert!(!evicted.is_empty(), "超预算时应有块被淘汰");
        for block in &evicted {
            assert_eq!(store.tier_of(block.block_idx), Tier::Cold);
        }
    }

    #[test]
    fn test_evict_under_budget_returns_empty() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 10000,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);
        let columns = vec![make_column(vec![ColumnValue::I64(1)])];
        store.demote_block(0, vec![1], vec![false], 1, &columns);

        assert!(store.evict_over_budget().is_empty(), "未超预算不应淘汰");
    }

    #[test]
    fn test_remove_block_from_hot() {
        let mut store = TieredStore::new(TieredConfig::default());
        store.register_hot(0, 100);
        store.register_hot(1, 200);

        store.remove_block(0);
        assert_eq!(store.tier_of(0), Tier::Cold);
        assert_eq!(store.tier_of(1), Tier::Hot);
        assert_eq!(store.stats().hot_blocks, 1);
    }

    #[test]
    fn test_remove_block_nonexistent() {
        let mut store = TieredStore::new(TieredConfig::default());
        store.remove_block(999);
        assert_eq!(store.stats().hot_blocks, 0);
    }

    #[test]
    fn test_stats_summary_format() {
        let store = TieredStore::new(TieredConfig::default());
        let summary = store.stats_summary();
        assert!(summary.contains("Hot(0 blocks"));
        assert!(summary.contains("Warm(0 blocks"));
        assert!(summary.contains("Cold(0 blocks"));
        assert!(summary.contains("MB"));
    }

    #[test]
    fn test_reset_stats() {
        let config = TieredConfig {
            hot_budget: 500,
            warm_budget: 5000,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);
        store.register_hot(0, 300);
        store.register_hot(1, 300);

        let columns = vec![make_column(vec![ColumnValue::I64(1)])];
        store.demote_block(0, vec![1], vec![false], 1, &columns);
        assert!(store.stats().demotions > 0);

        store.reset_stats();
        let stats = store.stats();
        assert_eq!(stats.demotions, 0);
        assert_eq!(stats.promotions, 0);
        assert_eq!(stats.evictions, 0);
    }

    #[test]
    fn test_warm_block_from_columns_roundtrip() {
        let columns = vec![
            make_column(vec![
                ColumnValue::I64(100),
                ColumnValue::I64(200),
                ColumnValue::I64(300),
            ]),
            make_column(vec![
                ColumnValue::Str("hello".into()),
                ColumnValue::Str("world".into()),
                ColumnValue::Null,
            ]),
        ];

        let warm = WarmBlock::from_columns(
            0,
            vec![1, 2, 3],
            vec![false, false, false],
            3,
            &columns,
            &CompressConfig::default(),
        );

        assert!(warm.original_size > 0);
        assert!(warm.compressed_size > 0);
        assert_eq!(warm.row_count, 3);
        assert_eq!(warm.keys, vec![1, 2, 3]);

        let decompressed = warm.decompress().expect("解压应成功");
        assert_eq!(decompressed.len(), 2);
        assert_eq!(decompressed[0].data.len(), 3);
    }

    #[test]
    fn test_warm_block_memory_usage() {
        let columns = vec![make_column(vec![
            ColumnValue::I64(1),
            ColumnValue::I64(2),
            ColumnValue::I64(3),
        ])];
        let warm = WarmBlock::from_columns(
            0,
            vec![1, 2, 3],
            vec![false, false, false],
            3,
            &columns,
            &CompressConfig::default(),
        );
        let usage = warm.memory_usage();
        assert!(usage > 0);
        assert!(usage < warm.original_size, "压缩后内存应小于原始大小");
    }

    #[test]
    fn test_estimate_blocks_size_empty() {
        let cols: Vec<ColumnBlock> = vec![];
        assert_eq!(estimate_blocks_size(&cols), 0);
    }

    #[test]
    fn test_estimate_blocks_size_single_column() {
        let col = make_column(vec![
            ColumnValue::I64(42),
            ColumnValue::Str("test".into()),
            ColumnValue::Null,
        ]);
        let size = estimate_blocks_size(&[col]);
        assert!(size > 0);
        // Null 不再计入 payload（tiered_store 压缩演进：80 = 头部+非空值）
        assert_eq!(size, 80);
    }

    #[test]
    fn test_estimate_blocks_size_multiple_columns() {
        let col1 = make_column(vec![ColumnValue::I64(1)]);
        let col2 = make_column(vec![ColumnValue::Bool(true)]);
        let size1 = estimate_blocks_size(std::slice::from_ref(&col1));
        let size2 = estimate_blocks_size(std::slice::from_ref(&col2));
        let size_both = estimate_blocks_size(&[col1, col2]);
        assert_eq!(size_both, size1 + size2);
    }

    #[test]
    fn test_lru_eviction_order() {
        let config = TieredConfig {
            hot_budget: 500,
            warm_budget: 5000,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);

        store.register_hot(0, 200);
        store.register_hot(1, 200);
        store.register_hot(2, 200);

        store.touch_hot(0);

        let needs = store.needs_demotion();
        if !needs.is_empty() {
            assert_eq!(needs[0], 1, "touch 后最旧的块应先被降级");
        }
    }

    #[test]
    fn test_full_demote_promote_evict_lifecycle() {
        let config = TieredConfig {
            hot_budget: 300,
            warm_budget: 1,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);

        store.register_hot(0, 200);
        assert_eq!(store.tier_of(0), Tier::Hot);

        let columns = vec![make_column(vec![ColumnValue::I64(1)])];
        store.demote_block(0, vec![1], vec![false], 1, &columns);
        assert_eq!(store.tier_of(0), Tier::Warm);

        let evicted = store.evict_over_budget();
        assert!(!evicted.is_empty());
        assert_eq!(store.tier_of(0), Tier::Cold);
    }
}

// ========================================================================
// 5. 执行器工具函数测试 (executor/utils.rs)
// ========================================================================

#[cfg(test)]
mod executor_utils_tests {
    use super::*;

    #[test]
    fn test_extract_table_filters_multi_table_format() {
        let mut filters = HashMap::new();
        filters.insert("users".to_string(), json!({"age": {"$gt": 25}}));
        filters.insert("orders".to_string(), json!({"total": {"$gte": 100}}));

        let result = make_executor()
            .extract_table_filters(&filters, "users")
            .unwrap();
        assert_eq!(result.len(), 1);
        assert!(result.get("age").is_some());
    }

    #[test]
    fn test_extract_table_filters_single_table_format() {
        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!("Alice"));
        filters.insert("age".to_string(), json!({"$gt": 20}));

        let result = make_executor()
            .extract_table_filters(&filters, "users")
            .unwrap();
        assert_eq!(result.len(), 2, "单表格式应保留所有字段");
        assert!(result.get("name").is_some());
        assert!(result.get("age").is_some());
    }

    #[test]
    fn test_extract_table_filters_excludes_dollar_operators() {
        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!("Alice"));
        filters.insert("$or".to_string(), json!([{"age": 20}]));

        let result = make_executor()
            .extract_table_filters(&filters, "users")
            .unwrap();
        assert_eq!(result.len(), 1, "应排除 $ 操作符");
        assert!(result.get("name").is_some());
        assert!(!result.get("$or").is_some());
    }

    #[test]
    fn test_extract_table_filters_excludes_same_table_name() {
        let mut filters = HashMap::new();
        filters.insert("users".to_string(), json!("something"));
        filters.insert("name".to_string(), json!("Alice"));

        let result = make_executor()
            .extract_table_filters(&filters, "users")
            .unwrap();
        assert!(result.get("name").is_some());
    }

    #[test]
    fn test_extract_table_filters_empty() {
        let filters: HashMap<String, Value> = HashMap::new();
        let result = make_executor()
            .extract_table_filters(&filters, "users")
            .unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn test_has_compound_filters_with_or() {
        let mut filters = HashMap::new();
        filters.insert("$or".to_string(), json!([{"a": 1}, {"b": 2}]));
        assert!(make_executor().has_compound_filters(&filters));
    }

    #[test]
    fn test_has_compound_filters_with_and() {
        let mut filters = HashMap::new();
        filters.insert("$and".to_string(), json!([{"a": 1}]));
        assert!(make_executor().has_compound_filters(&filters));
    }

    #[test]
    fn test_has_compound_filters_with_not() {
        let mut filters = HashMap::new();
        filters.insert("$not".to_string(), json!({"a": 1}));
        assert!(make_executor().has_compound_filters(&filters));
    }

    #[test]
    fn test_has_compound_filters_with_nor() {
        let mut filters = HashMap::new();
        filters.insert("$nor".to_string(), json!([{"a": 1}]));
        assert!(make_executor().has_compound_filters(&filters));
    }

    #[test]
    fn test_has_compound_filters_without_compound() {
        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!("Alice"));
        filters.insert("age".to_string(), json!({"$gt": 20}));
        assert!(!make_executor().has_compound_filters(&filters));
    }

    #[test]
    fn test_has_compound_filters_empty() {
        let filters: HashMap<String, Value> = HashMap::new();
        assert!(!make_executor().has_compound_filters(&filters));
    }

    #[test]
    fn test_detect_join_tables_no_join() {
        let storage = Arc::new(BitcaskBackend::open_memory().unwrap());
        let executor = DsqpExecutor::new(storage);
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters: {
                let mut m = HashMap::new();
                m.insert("name".to_string(), json!("Alice"));
                m
            },
            ..Default::default()
        };
        let tables = executor.detect_join_tables(&req);
        assert!(tables.is_empty(), "无跨表字段时不应检测到 JOIN");
    }

    #[test]
    fn test_detect_join_tables_empty_request() {
        let storage = Arc::new(BitcaskBackend::open_memory().unwrap());
        let executor = DsqpExecutor::new(storage);
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            ..Default::default()
        };
        let tables = executor.detect_join_tables(&req);
        assert!(tables.is_empty());
    }
}

// ========================================================================
// 6. 备份/恢复集成测试 (executor/backup_ops.rs)
// ========================================================================

#[cfg(test)]
mod backup_restore_tests {
    use super::*;

    #[test]
    fn test_backup_requires_path() {
        let executor = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            backup_path: None,
            ..Default::default()
        };
        let result = executor.execute_backup(&req);
        assert!(result.is_err(), "没有 backup_path 应返回错误");
    }

    #[test]
    fn test_restore_requires_path() {
        let executor = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            backup_path: None,
            ..Default::default()
        };
        let result = executor.execute_restore(&req);
        assert!(result.is_err(), "没有 backup_path 应返回错误");
    }

    #[test]
    fn test_backup_restore_empty_db() {
        let executor = make_executor();
        let temp_dir = TempDir::new().unwrap();
        let backup_path = temp_dir.path().join("empty_backup.pksb");
        let path_str = backup_path.to_string_lossy().to_string();

        let backup_req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            backup_path: Some(path_str.clone()),
            ..Default::default()
        };
        let backup_resp = executor.execute_backup(&backup_req);
        assert!(backup_resp.is_ok(), "空数据库备份应成功");

        let restore_req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            backup_path: Some(path_str),
            ..Default::default()
        };
        let restore_resp = executor.execute_restore(&restore_req);
        assert!(restore_resp.is_ok(), "空数据库恢复应成功");
    }

    #[test]
    fn test_backup_creates_file() {
        let executor = make_executor();
        let temp_dir = TempDir::new().unwrap();
        let backup_path = temp_dir.path().join("test_create.pksb");
        let path_str = backup_path.to_string_lossy().to_string();

        assert!(!backup_path.exists(), "备份文件不应预先存在");

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            backup_path: Some(path_str),
            ..Default::default()
        };
        executor.execute_backup(&req).unwrap();
        assert!(backup_path.exists(), "备份操作后文件应存在");
        assert!(
            backup_path.metadata().unwrap().len() > 0,
            "备份文件不应为空"
        );
    }

    #[test]
    fn test_restore_nonexistent_file() {
        let executor = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            backup_path: Some("/nonexistent/path/backup.pksb".to_string()),
            ..Default::default()
        };
        let result = executor.execute_restore(&req);
        assert!(result.is_err(), "恢复不存在的文件应返回错误");
    }

    #[test]
    fn test_restore_corrupted_file() {
        let executor = make_executor();
        let temp_dir = TempDir::new().unwrap();
        let backup_path = temp_dir.path().join("corrupted.pksb");
        std::fs::write(&backup_path, b"NOT A VALID BACKUP FILE").unwrap();

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            backup_path: Some(backup_path.to_string_lossy().to_string()),
            ..Default::default()
        };
        let result = executor.execute_restore(&req);
        assert!(result.is_err(), "恢复损坏文件应返回错误");
    }

    #[test]
    fn test_backup_with_data_and_restore() {
        let executor = make_executor();
        let temp_dir = TempDir::new().unwrap();

        let create_req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "backup_test".to_string(),
            data: json!({
                "name": "backup_test",
                "fields": [
                    {"name": "name", "type": "string"},
                    {"name": "value", "type": "number"}
                ]
            }),
            ..Default::default()
        };
        let _ = executor.execute(&create_req);

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "backup_test".to_string(),
            data: json!({"name": "item1", "value": 42}),
            ..Default::default()
        };
        let _ = executor.execute(&insert_req);

        let backup_path = temp_dir.path().join("with_data.pksb");
        let path_str = backup_path.to_string_lossy().to_string();
        let backup_req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            backup_path: Some(path_str.clone()),
            ..Default::default()
        };
        let backup_resp = executor.execute_backup(&backup_req);
        assert!(backup_resp.is_ok(), "带数据的备份应成功");

        let restore_req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            backup_path: Some(path_str),
            ..Default::default()
        };
        let restore_resp = executor.execute_restore(&restore_req);
        assert!(restore_resp.is_ok(), "带数据的恢复应成功");
    }
}

// ========================================================================
// 7. 综合集成测试
// ========================================================================

#[cfg(test)]
mod integration_tests {
    use super::*;

    #[test]
    fn test_serialize_filter_compress_pipeline() {
        let row = make_row(
            1,
            vec![
                ("name", small_str("Integration Test")),
                ("score", CompactValue::I64(100)),
                ("active", CompactValue::Bool(true)),
            ],
        );

        let json_bytes = row_to_json_bytes(&row);
        assert!(!json_bytes.is_empty());

        let compressed = value_compress::compress(&json_bytes);
        let payload = if value_compress::is_compressed(&compressed) {
            value_compress::decompress(&compressed).expect("解压应成功")
        } else {
            compressed
        };

        let restored = deserialize_row_json(&payload).expect("反序列化应成功");
        assert_eq!(restored.key, 1);
        assert_eq!(
            restored.get("name").unwrap().as_str(),
            Some("Integration Test")
        );
        assert_eq!(restored.get("score").unwrap().as_i64(), Some(100));

        let rows = vec![restored];
        let mut filters = HashMap::new();
        filters.insert("score".to_string(), json!({"$gte": 50}));
        let filtered = filter_rows(rows, &filters);
        assert_eq!(filtered.len(), 1);
    }

    #[test]
    fn test_update_then_filter_workflow() {
        let mut row = make_row(
            1,
            vec![
                ("counter", CompactValue::I64(0)),
                ("status", small_str("pending")),
            ],
        );

        apply_update_operation_to_value(row.get_mut("counter").unwrap(), &UpdateOperation::Inc)
            .unwrap();
        apply_update_operation_to_value(
            row.get_mut("counter").unwrap(),
            &UpdateOperation::Add(9.0),
        )
        .unwrap();
        assert_eq!(row.get("counter").unwrap().as_f64(), Some(10.0));

        let rows = vec![row];
        let mut filters = HashMap::new();
        filters.insert("counter".to_string(), json!({"$between": [5, 15]}));
        let result = filter_rows(rows, &filters);
        assert_eq!(result.len(), 1);
    }

    #[test]
    fn test_project_then_serialize() {
        let rows = vec![make_row(
            1,
            vec![
                ("id", CompactValue::I64(1)),
                ("name", small_str("Alice")),
                ("secret", small_str("hidden")),
            ],
        )];

        let mut fields = HashMap::new();
        fields.insert(
            "users".to_string(),
            vec!["id".to_string(), "name".to_string()],
        );
        let projected = project_fields(rows, &fields, "users");
        assert_eq!(projected.len(), 1);
        assert!(!projected[0].get("secret").is_some());

        let bytes = row_to_json_bytes(&projected[0]);
        let restored = deserialize_row_json(&bytes).unwrap();
        assert!(!restored.get("secret").is_some());
        assert_eq!(restored.get("name").unwrap().as_str(), Some("Alice"));
    }

    #[test]
    fn test_tiered_store_with_compress_pipeline() {
        let mut values = Vec::new();
        for i in 0..100 {
            values.push(ColumnValue::I64(i));
        }
        let column = make_column(values);
        let size = estimate_blocks_size(std::slice::from_ref(&column));

        // hot_budget 设为 size*3：demote 后 available=size*3，
        // size_aware_promote_allowed 判定 size <= size*3/2 成立。
        // （原 size/2 会导致 promote 数学上恒失败：size <= (size/2)/2）
        let config = TieredConfig {
            hot_budget: size * 3,
            warm_budget: size * 10,
            compress_config: CompressConfig::default(),
            ..Default::default()
        };
        let mut store = TieredStore::new(config);

        store.register_hot(0, size);

        let keys: Vec<i64> = (0..100).collect();
        let deleted = vec![false; 100];
        store.demote_block(0, keys, deleted, 100, &[column]);
        assert_eq!(store.tier_of(0), Tier::Warm);
        assert_eq!(store.stats().demotions, 1);

        let promoted = store.promote_block(0);
        assert!(promoted.is_some());
        assert_eq!(store.tier_of(0), Tier::Hot);
        assert_eq!(store.stats().promotions, 1);
    }

    #[test]
    fn test_values_to_compact_then_filter() {
        let mut values = HashMap::new();
        values.insert("name".to_string(), json!("Bob"));
        values.insert("age".to_string(), json!(28));
        values.insert("city".to_string(), json!("Shanghai"));

        let field_names = vec!["name".to_string(), "age".to_string(), "city".to_string()];
        let compact = values_to_compact(&values, &field_names);

        let row = Row {
            key: 1,
            field_names: Arc::new(field_names),
            values: compact.into_iter().collect(),
         system_values: std::collections::HashMap::new()};

        let mut filters = HashMap::new();
        filters.insert("city".to_string(), json!("Shanghai"));
        filters.insert("age".to_string(), json!({"$gte": 18}));

        let result = filter_rows(vec![row], &filters);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].get("name").unwrap().as_str(), Some("Bob"));
    }

    #[test]
    fn test_parse_snapshot_key_then_serialize() {
        let (table, key) = parse_snapshot_key("users:123");
        assert_eq!(table, "users");
        assert_eq!(key, 123);

        let row = make_row(key, vec![("table_name", small_str(table))]);
        let bytes = row_to_json_bytes(&row);
        let restored = deserialize_row_json(&bytes).unwrap();
        assert_eq!(restored.key, 123);
        assert_eq!(restored.get("table_name").unwrap().as_str(), Some("users"));
    }
}
