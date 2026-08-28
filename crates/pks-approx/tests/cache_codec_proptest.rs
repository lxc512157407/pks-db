//! Approx 缓存编解码 Proptest（pks-approx）。
//!
//! 被测：encode_rows_binary → decode_rows_binary 往返（approx_query_cache/cache.rs）。
//!
//! 属性：
//! 1. 往返无损（结构保持）：行数/字段集逐元素一致
//! 2. 数值值往返精确（i64/u64/bool/string/short-int 值域内）
//! 3. 确定性：同输入两次编码输出逐字节相等

use pks_approx::approx_query_cache::{decode_rows_binary, encode_rows_binary};
use proptest::prelude::*;
use serde_json::{json, Value};
use std::collections::HashMap;

fn arb_row() -> impl Strategy<Value = HashMap<String, Value>> {
    prop::collection::hash_map(
        "[a-z]{1,10}",
        prop_oneof![
            (0i64..1000).prop_map(|v| json!(v)),
            any::<bool>().prop_map(|b| json!(b)),
            "[a-z]{1,8}".prop_map(|s| json!(s)),
        ],
        0..5,
    )
}

proptest! {
    /// 属性 1：往返结构无损——行数、每行字段集（key 集合）完全一致
    #[test]
    fn prop_roundtrip_structure(rows in proptest::collection::vec(arb_row(), 0..15)) {
        let encoded = encode_rows_binary(&rows).expect("encode must succeed");
        let decoded = decode_rows_binary(&encoded);

        prop_assert_eq!(decoded.len(), rows.len(), "行数不一致");
        for (i, (orig, dec)) in rows.iter().zip(decoded.iter()).enumerate() {
            let orig_keys: std::collections::HashSet<&String> = orig.keys().collect();
            let dec_keys: std::collections::HashSet<&String> = dec.keys().collect();
            prop_assert_eq!(orig_keys, dec_keys, "field set mismatch");
        }
    }

    /// 属性 2：数值/布尔/字符串值往返精确
    #[test]
    fn prop_roundtrip_values(rows in proptest::collection::vec(arb_row(), 0..15)) {
        let encoded = encode_rows_binary(&rows).expect("encode");
        let decoded = decode_rows_binary(&encoded);

        for (i, (orig, dec)) in rows.iter().zip(decoded.iter()).enumerate() {
            for (k, orig_v) in orig {
                let dec_v = dec.get(k).expect("field missing");
                prop_assert_eq!(dec_v, orig_v, "value mismatch");
            }
        }
    }

    /// 属性 3：编码确定性——同输入两次编码逐字节相等
    #[test]
    fn prop_encode_deterministic(rows in proptest::collection::vec(arb_row(), 0..15)) {
        let e1 = encode_rows_binary(&rows).expect("encode #1");
        let e2 = encode_rows_binary(&rows).expect("encode #2");
        prop_assert_eq!(e1, e2, "同输入编码非确定");
    }
}
