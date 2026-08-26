//! v1.6 S4 验收：Arrow 载荷往返 + JSON wire 零变化

use pks_common::protocol_types::response::DsqpResponse;
use pks_executor::DsqpExecutor;
use serde_json::json;

#[cfg(feature = "payload_formats")]
use base64::Engine;
#[cfg(feature = "payload_formats")]
use arrow_array::Array;

// ── JSON wire 零变化 ──────────────────────────────────────────────────

#[test]
fn s4_json_wire_zero_change_default_response() {
    let v = serde_json::to_value(&DsqpResponse::ok_empty("select", "t")).unwrap();
    assert!(v.get("response_format").is_none(), "response_format 应 skip_serializing_if");
    assert!(v.get("data_arrow").is_none(), "data_arrow 应 skip_serializing_if");
    assert_eq!(v.get("status").and_then(|s| s.as_str()), Some("success"));
}

// ── Arrow 往返（feature = payload_formats） ──────────────────────────

#[cfg(feature = "payload_formats")]
mod arrow {
    use super::*;

    #[test]
    fn s4_encode_data_arrow_empty_returns_none() {
        let result = DsqpExecutor::encode_data_arrow(&[]);
        assert!(result.is_none(), "空数据应返回 None，不触发编码");
    }

    #[test]
    fn s4_encode_data_arrow_single_row() {
        let data = vec![{
            let mut row = std::collections::HashMap::new();
            row.insert("id".into(), json!(1));
            row.insert("name".into(), json!("alice"));
            row
        }];

        let b64 = DsqpExecutor::encode_data_arrow(&data).expect("encode 应成功");
        assert!(!b64.is_empty());

        let bytes = base64::engine::general_purpose::STANDARD.decode(&b64).unwrap();
        let mut reader = arrow_ipc::reader::StreamReader::try_new(bytes.as_slice(), None).unwrap();
        let batch = reader.next().unwrap().unwrap();
        let schema = batch.schema();
        let fields: Vec<_> = schema.fields().iter().map(|f| f.name()).collect();

        let id_col = batch.column(0).as_any().downcast_ref::<arrow_array::Int64Array>().unwrap();
        assert_eq!(id_col.value(0), 1);

        let name_col = batch.column(1).as_any().downcast_ref::<arrow_array::StringArray>().unwrap();
        assert_eq!(name_col.value(0), "alice");
    }

    #[test]
    fn s4_encode_data_arrow_multi_row_mixed_types() {
        let data = vec![
            {
                let mut row = std::collections::HashMap::new();
                row.insert("id".into(), json!(1));
                row.insert("score".into(), json!(95.5));
                row.insert("active".into(), json!(true));
                row
            },
            {
                let mut row = std::collections::HashMap::new();
                row.insert("id".into(), json!(2));
                row.insert("score".into(), json!(87.0));
                row.insert("active".into(), json!(false));
                row
            },
        ];

        let b64 = DsqpExecutor::encode_data_arrow(&data).expect("encode 应成功");
        let bytes = base64::engine::general_purpose::STANDARD.decode(&b64).unwrap();
        let mut reader = arrow_ipc::reader::StreamReader::try_new(bytes.as_slice(), None).unwrap();
        let batch = reader.next().unwrap().unwrap();

        assert_eq!(batch.num_rows(), 2);
        let schema = batch.schema();
        let fields: Vec<_> = schema.fields().iter().map(|f| f.name()).collect();
        assert_eq!(fields, vec!["active", "id", "score"]);

        // active: Boolean (col 0)
        let bool_col = batch.column(0).as_any().downcast_ref::<arrow_array::BooleanArray>().unwrap();
        assert!(bool_col.value(0));
        assert!(!bool_col.value(1));

        // id: Int64 (col 1)
        let id_col = batch.column(1).as_any().downcast_ref::<arrow_array::Int64Array>().unwrap();
        assert_eq!(id_col.value(0), 1);
        assert_eq!(id_col.value(1), 2);

        // score: Float64 (col 2)
        let score_col = batch.column(2).as_any().downcast_ref::<arrow_array::Float64Array>().unwrap();
        assert!((score_col.value(0) - 95.5).abs() < 0.01);
        assert!((score_col.value(1) - 87.0).abs() < 0.01);
    }

    #[test]
    fn s4_encode_data_arrow_with_nulls() {
        let data = vec![{
            let mut row = std::collections::HashMap::new();
            row.insert("id".into(), json!(1));
            row.insert("name".into(), json!("alice"));
            row.insert("optional".into(), json!(serde_json::Value::Null));
            row
        }];

        let b64 = DsqpExecutor::encode_data_arrow(&data).expect("encode 应成功");
        let bytes = base64::engine::general_purpose::STANDARD.decode(&b64).unwrap();
        let mut reader = arrow_ipc::reader::StreamReader::try_new(bytes.as_slice(), None).unwrap();
        let batch = reader.next().unwrap().unwrap();

        assert_eq!(batch.num_rows(), 1);
        let optional_col = batch.column(2).as_any().downcast_ref::<arrow_array::StringArray>().unwrap();
        assert!(optional_col.is_null(0));
    }
}
