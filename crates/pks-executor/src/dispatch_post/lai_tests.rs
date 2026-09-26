//! LAI 路由测试（自 dispatch_post.rs 头部测试块外置，内容 1:1）。
#[cfg(all(test, feature = "learned-index"))]
mod tests {
    use crate::dispatch_post::record_lai_query;
    use crate::DsqpExecutor;
    use crate::entity::EntityDef;
    use crate::protocol::response::DsqpResponse;
    use crate::storage::learned_index::AdaptiveRouter;
    use dashmap::DashMap;
    use serde_json::json;
    use serde_json::Value;
    use std::collections::HashMap;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::RwLock;

    #[cfg(feature = "payload_formats")]
    use arrow_array::{Array, BooleanArray, Float64Array, Int64Array, StringArray};
    #[cfg(feature = "payload_formats")]
    use arrow_ipc::reader::StreamReader;
    #[cfg(feature = "payload_formats")]
    use arrow_schema::DataType;
    #[cfg(feature = "payload_formats")]
    use base64::Engine;

    #[test]
    fn l1_record_lai_query_recovers_from_poisoned_router_lock() {
        let router = RwLock::new(AdaptiveRouter::new());
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _guard = router.write().expect("write lock should be available");
            panic!("poison adaptive router lock");
        }));

        let filters: HashMap<String, Value> = HashMap::new();
        let entity_graph: DashMap<String, EntityDef> = DashMap::new();
        record_lai_query(&router, "orders", &filters, Some(1), 10, &entity_graph);

        let guard = match router.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let features = guard.learner().get_features();
        assert_eq!(features.len(), 1);
        assert_eq!(features[0].table, "orders");
        assert_eq!(features[0].field, "_pk");
        assert_eq!(features[0].query_count, 1);
    }

    // ── v1.6 S4 验收：Arrow 往返 + JSON wire 零变化 ──────────────────

    /// 验证 DsqpResponse 默认序列化不含 v1.6 新增字段（wire 零变化）。
    #[test]
    fn s4_json_wire_zero_change() {
        let v = serde_json::to_value(&DsqpResponse::ok_empty("select", "t")).unwrap();
        // v1.6 新增字段仅在显式设置时出现
        assert!(v.get("response_format").is_none(), "response_format 应 skip_serializing_if");
        assert!(v.get("data_arrow").is_none(), "data_arrow 应 skip_serializing_if");
        assert!(v.get("impact").is_none());
        assert!(v.get("confirm_token").is_none());
        // 原有字段不变
        assert_eq!(v.get("status").and_then(|s| s.as_str()), Some("success"));
        assert_eq!(v.get("operation").and_then(|s| s.as_str()), Some("select"));
    }

    /// 验证 encode_data_arrow 空数据返回 None（不触发编码）。
    #[cfg(feature = "payload_formats")]
    #[test]
    fn s4_encode_data_arrow_empty_returns_none() {
        let result = DsqpExecutor::encode_data_arrow(&[]);
        assert!(result.is_none());
    }

    /// 验证 encode_data_arrow 往返：编码 → 解码 → 行数据相等。
    #[cfg(feature = "payload_formats")]
    #[test]
    fn s4_encode_data_arrow_roundtrip() {
        let data: Vec<HashMap<String, Value>> = vec![
            HashMap::from([
                ("id".into(), json!(1)),
                ("name".into(), json!("alice")),
                ("score".into(), json!(95.5)),
                ("active".into(), json!(true)),
            ]),
            HashMap::from([
                ("id".into(), json!(2)),
                ("name".into(), json!("bob")),
                ("score".into(), json!(87.0)),
                ("active".into(), json!(false)),
            ]),
        ];

        let b64 = DsqpExecutor::encode_data_arrow(&data).expect("encode 应成功");
        assert!(!b64.is_empty());

        // 解码 base64 → Arrow IPC stream
        let bytes = base64::engine::general_purpose::STANDARD.decode(&b64).unwrap();
        let mut reader = arrow_ipc::reader::StreamReader::try_new(bytes.as_slice(), None).unwrap();
        let batch = reader.next().unwrap().unwrap();

        // 验证 schema 列名与类型
        let schema = batch.schema();
        let fields: Vec<_> = schema.fields().iter().map(|f| f.name()).collect();
        assert_eq!(fields, vec!["id", "name", "score", "active"]);

        // 验证行数据还原
        let rows: Vec<HashMap<String, Value>> = (0..batch.num_rows())
            .map(|i| {
                let mut row = HashMap::new();
                for (col_idx, col_name) in fields.iter().enumerate() {
                    let col = batch.column(col_idx);
                    let val = match col.data_type() {
                        arrow_schema::DataType::Int64 => {
                            let arr = col.as_any().downcast_ref::<arrow_array::Int64Array>().unwrap();
                            Value::Number(if arr.is_null(i) { 0.into() } else { arr.value(i).into() })
                        }
                        arrow_schema::DataType::Float64 => {
                            let arr = col.as_any().downcast_ref::<arrow_array::Float64Array>().unwrap();
                            Value::Number(serde_json::Number::from_f64(if arr.is_null(i) { 0.0 } else { arr.value(i) }).expect("f64 非 NaN/inf 必可转 Number"))
                        }
                        arrow_schema::DataType::Boolean => {
                            let arr = col.as_any().downcast_ref::<arrow_array::BooleanArray>().unwrap();
                            Value::Bool(if arr.is_null(i) { false } else { arr.value(i) })
                        }
                        arrow_schema::DataType::Utf8 => {
                            let arr = col.as_any().downcast_ref::<arrow_array::StringArray>().unwrap();
                            Value::String(if arr.is_null(i) { String::new() } else { arr.value(i).to_string() })
                        }
                        _ => Value::Null,
                    };
                    row.insert(col_name.to_string(), val);
                }
                row
            })
            .collect();

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get("id").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(rows[0].get("name").and_then(|v| v.as_str()), Some("alice"));
        assert_eq!(rows[0].get("score").and_then(|v| v.as_f64()), Some(95.5));
        assert_eq!(rows[0].get("active").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(rows[1].get("id").and_then(|v| v.as_u64()), Some(2));
        assert_eq!(rows[1].get("name").and_then(|v| v.as_str()), Some("bob"));
    }
}
