//! serialize/types.rs 单元测试（自描述行编解码，基线 0%）
//!
//! 覆盖：encode/decode 往返（shared 命中与未命中两分支）、畸形输入防护、
//! 字段匹配（match_field_in_self_describing）、投影（project_fields_from_self_describing）。

use crate::bitcask_backend::serialize::types::{
    decode_self_describing_payload, encode_self_describing_payload,
    match_field_in_self_describing, project_fields_from_self_describing,
};
use pks_common::value::{CompactValue, Row};
use std::sync::Arc;

fn make_row(key: i64, fields: &[&str], values: Vec<CompactValue>) -> Row {
    Row {
        key,
        field_names: Arc::new(fields.iter().map(|s| s.to_string()).collect()),
        values: values.into(),
     system_values: std::collections::HashMap::new()}
}

/// 全值域行：覆盖 encode_value_to_bytes 的各 tag 分支
fn full_row(key: i64) -> Row {
    make_row(
        key,
        &["nul", "boo", "i", "f", "s", "empty_s", "arr", "obj"],
        vec![
            CompactValue::Null,
            CompactValue::Bool(true),
            CompactValue::I64(-9_000_000_000),
            CompactValue::F64(3.25),
            CompactValue::String("值value".to_string()),
            CompactValue::String(String::new()),
            CompactValue::Json(serde_json::json!([1, "x"])),
            CompactValue::Json(serde_json::json!({"k": false})),
        ],
    )
}

mod roundtrip {
    use super::*;

    /// shared_fn 数量匹配 → 共享字段名分支（跳过内嵌名）
    #[test]
    fn decode_with_matching_shared_names() {
        let row = full_row(7);
        let payload = encode_self_describing_payload(&row);
        let decoded = decode_self_describing_payload(7, &payload, &row.field_names)
            .expect("shared 分支往返失败");
        assert_eq!(decoded.key, 7);
        assert_eq!(decoded.values, row.values);
        // shared 命中时直接复用同一 Arc
        assert!(Arc::ptr_eq(&decoded.field_names, &row.field_names));
    }

    /// shared_fn 数量不匹配 → 内嵌字段名分支
    #[test]
    fn decode_with_embedded_names() {
        let row = full_row(9);
        let payload = encode_self_describing_payload(&row);
        let wrong_shared: Arc<Vec<String>> = Arc::new(vec!["a".to_string()]); // 长度不符
        let decoded = decode_self_describing_payload(9, &payload, &wrong_shared)
            .expect("embedded 分支往返失败");
        assert_eq!(decoded.field_names, row.field_names);
        assert_eq!(decoded.values, row.values);
    }

    /// 空行（0 字段）往返
    #[test]
    fn empty_row_roundtrip() {
        let row = make_row(1, &[], vec![]);
        let payload = encode_self_describing_payload(&row);
        let decoded = decode_self_describing_payload(1, &payload, &row.field_names).unwrap();
        assert_eq!(decoded.values.len(), 0);
    }

    /// 字段数超过 values 长度时缺省补 Null
    #[test]
    fn fewer_values_than_names_fills_null() {
        let row = make_row(2, &["a", "b", "c"], vec![CompactValue::I64(1)]);
        let payload = encode_self_describing_payload(&row);
        let decoded = decode_self_describing_payload(2, &payload, &Arc::new(vec![])).unwrap();
        assert_eq!(decoded.values[0], CompactValue::I64(1));
        assert_eq!(decoded.values[1], CompactValue::Null);
        assert_eq!(decoded.values[2], CompactValue::Null);
    }
}

mod malformed {
    use super::*;

    #[test]
    fn too_short_payload_is_none() {
        let shared: Arc<Vec<String>> = Arc::new(vec![]);
        assert!(decode_self_describing_payload(0, &[], &shared).is_none());
        assert!(decode_self_describing_payload(0, &[1, 2, 3], &shared).is_none());
    }

    /// num_fields 注入超大值（DoS 防护：MAX_FIELDS + 每字段至少 2 字节校验）
    #[test]
    fn huge_num_fields_rejected() {
        let mut data = vec![0u8; 4];
        data[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        let shared: Arc<Vec<String>> = Arc::new(vec![]);
        assert!(decode_self_describing_payload(0, &data, &shared).is_none());
        // 与数据长度不一致的中等值也应拒绝
        let mut mid = vec![0u8; 4];
        mid[0..4].copy_from_slice(&100_000u32.to_le_bytes());
        assert!(decode_self_describing_payload(0, &mid, &shared).is_none());
    }

    /// 字段名声称超长但 payload 不足 → 优雅 None（不 panic）
    #[test]
    fn oversized_name_len_rejected() {
        // num_fields=1 + name_len=0xFFFF + 无数据
        let mut data = vec![1u8, 0, 0, 0, 0xFF, 0xFF];
        let shared: Arc<Vec<String>> = Arc::new(vec![]);
        assert!(decode_self_describing_payload(0, &data, &shared).is_none());
        // shared 命中分支同样防护
        let shared2: Arc<Vec<String>> = Arc::new(vec!["x".to_string()]);
        assert!(decode_self_describing_payload(0, &data, &shared2).is_none());
    }

    /// 值区截断 → None
    #[test]
    fn truncated_value_rejected() {
        let row = make_row(3, &["v"], vec![CompactValue::String("hello".to_string())]);
        let payload = encode_self_describing_payload(&row);
        // 砍掉尾部若干字节
        for cut in 1..payload.len() {
            let shared: Arc<Vec<String>> = Arc::new(vec!["v".to_string()]);
            let _ = decode_self_describing_payload(3, &payload[..cut], &shared);
        }
        // 不 panic 即通过（部分截断可能恰好合法，只验证健壮性）
    }
}

mod field_match {
    use super::*;

    fn payload_of(row: &Row) -> Vec<u8> {
        encode_self_describing_payload(row)
    }

    #[test]
    fn matches_existing_field() {
        let row = make_row(1, &["id", "name"], vec![
            CompactValue::I64(1),
            CompactValue::String("bob".to_string()),
        ]);
        let p = payload_of(&row);
        assert!(match_field_in_self_describing(
            &p,
            "name",
            &CompactValue::String("bob".to_string()),
            0, // Eq 的 binary op code
        ));
        // 不等值不匹配
        assert!(!match_field_in_self_describing(
            &p,
            "name",
            &CompactValue::String("alice".to_string()),
            0,
        ));
    }

    #[test]
    fn missing_field_returns_false() {
        let row = make_row(1, &["id"], vec![CompactValue::I64(5)]);
        let p = payload_of(&row);
        assert!(!match_field_in_self_describing(
            &p,
            "ghost",
            &CompactValue::I64(5),
            0,
        ));
    }

    #[test]
    fn malformed_payload_returns_false() {
        assert!(!match_field_in_self_describing(
            &[1, 2],
            "f",
            &CompactValue::Null,
            0,
        ));
    }
}

mod projection {
    use super::*;

    #[test]
    fn projects_selected_fields() {
        let row = make_row(4, &["a", "b", "c"], vec![
            CompactValue::I64(10),
            CompactValue::I64(20),
            CompactValue::I64(30),
        ]);
        let p = encode_self_describing_payload(&row);
        let projected_fn: Arc<Vec<String>> = Arc::new(vec!["a".to_string(), "c".to_string()]);
        let out = project_fields_from_self_describing(4, &p, &[0, 2], &projected_fn)
            .expect("投影失败");
        assert_eq!(out.key, 4);
        let expected: smallvec::SmallVec<[CompactValue; 8]> =
            vec![CompactValue::I64(10), CompactValue::I64(30)].into();
        assert_eq!(out.values, expected);
    }

    #[test]
    fn empty_projection() {
        let row = make_row(4, &["a"], vec![CompactValue::I64(1)]);
        let p = encode_self_describing_payload(&row);
        let empty_fn: Arc<Vec<String>> = Arc::new(vec![]);
        let out = project_fields_from_self_describing(4, &p, &[], &empty_fn).unwrap();
        assert_eq!(out.values.len(), 0);
    }

    #[test]
    fn malformed_projection_is_none() {
        let empty_fn: Arc<Vec<String>> = Arc::new(vec![]);
        assert!(project_fields_from_self_describing(0, &[0u8; 2], &[0], &empty_fn).is_none());
    }
}
