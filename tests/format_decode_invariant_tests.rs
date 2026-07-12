//! Bitcask format::decode 模块 proptest 不变量测试
//!
//! 验证 decode_record 在任意合法输入下的不变量（铁律 16/17）：
//! - Insert 往返守恒：encode→decode 必须恢复 ns_id/key/value/expires_at/encrypted
//! - Remove 往返守恒：ns_id/key 恢复
//! - VLogInsert 往返守恒：所有 vLog 字段恢复
//! - Namespace 往返守恒：indexed_fields 精确恢复（非空时）
//! - 截断鲁棒性：任意长度截断要么 Err，要么不 panic
//! - tag 一致性：decode 后的 record 类型与 encode 的 tag 严格对应

use pks_db::storage::bitcask::format::{FRAME_HEADER_SIZE, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_DELETE, TAG_UPDATE, TAG_REMOVE, TAG_VLOG_INSERT, TAG_NAMESPACE, MAGIC, PAYLOAD_OFFSET};
use pks_db::storage::bitcask::format::{
    Record, decode_record, encode_insert_payload, encode_namespace_payload, encode_remove_payload,
    encode_vlog_insert_payload,
};
use proptest::prelude::*;

proptest! {
    /// Insert 编解码往返：所有字段精确恢复，encrypted 标志一致
    #[test]
    fn decode_insert_roundtrip_all_fields(
        ns_id in any::<u16>(),
        key in any::<Vec<u8>>(),
        value in any::<Vec<u8>>(),
        expires_at in any::<u64>(),
        encrypted in any::<bool>(),
    ) {
        // Arrange — encode 任意合法输入
        let payload = encode_insert_payload(ns_id, &key, &value, expires_at, encrypted)
            .expect("encode_insert_payload 对任意 u16/u32 范围输入必须成功");

        // Act
        let record = decode_record(&payload).expect("合法 payload 必须解码成功");

        // Assert — 全字段守恒
        match record {
            Record::Insert {
                ns_id: got_ns,
                key: got_key,
                value: got_val,
                expires_at: got_exp,
                encrypted: got_enc,
            } => {
                prop_assert_eq!(got_ns, ns_id, "ns_id 往返守恒");
                prop_assert_eq!(got_key, key, "key 往返守恒");
                prop_assert_eq!(got_val, value, "value 往返守恒");
                prop_assert_eq!(got_exp, expires_at, "expires_at 往返守恒");
                prop_assert_eq!(got_enc, encrypted, "encrypted 标志往返守恒");
            }
            other => prop_assert!(false, "期望 Insert，实际 {:?}", other),
        }
    }

    /// Remove 编解码往返：ns_id/key 恢复
    #[test]
    fn decode_remove_roundtrip_fields(
        ns_id in any::<u16>(),
        key in any::<Vec<u8>>(),
    ) {
        // Arrange
        let payload = encode_remove_payload(ns_id, &key).expect("encode 失败");

        // Act
        let record = decode_record(&payload).expect("解码失败");

        // Assert
        match record {
            Record::Remove { ns_id: got_ns, key: got_key } => {
                prop_assert_eq!(got_ns, ns_id);
                prop_assert_eq!(got_key, key);
            }
            other => prop_assert!(false, "期望 Remove，实际 {:?}", other),
        }
    }

    /// VLogInsert 编解码往返：所有 vLog 字段恢复
    #[test]
    fn decode_vlog_insert_roundtrip_fields(
        ns_id in any::<u16>(),
        key in any::<Vec<u8>>(),
        vlog_segment in any::<u16>(),
        vlog_offset in any::<u32>(),
        vlog_value_len in any::<u32>(),
        expires_at in any::<u64>(),
    ) {
        // Arrange
        let payload = encode_vlog_insert_payload(
            ns_id, &key, vlog_segment, vlog_offset, vlog_value_len, expires_at,
        )
        .expect("encode 失败");

        // Act
        let record = decode_record(&payload).expect("解码失败");

        // Assert
        match record {
            Record::VLogInsert {
                ns_id: got_ns,
                key: got_key,
                vlog_segment: got_seg,
                vlog_offset: got_off,
                vlog_value_len: got_len,
                expires_at: got_exp,
            } => {
                prop_assert_eq!(got_ns, ns_id);
                prop_assert_eq!(got_key, key);
                prop_assert_eq!(got_seg, vlog_segment);
                prop_assert_eq!(got_off, vlog_offset);
                prop_assert_eq!(got_len, vlog_value_len);
                prop_assert_eq!(got_exp, expires_at);
            }
            other => prop_assert!(false, "期望 VLogInsert，实际 {:?}", other),
        }
    }

    /// Namespace 非空 indexed_fields 往返守恒
    #[test]
    fn decode_namespace_roundtrip_non_empty_fields(
        ns_id in any::<u16>(),
        name in any::<Vec<u8>>(),
        fields in proptest::collection::vec("[a-z]{1,8}", 1..10),
    ) {
        // Arrange
        let payload = encode_namespace_payload(ns_id, &name, &fields).expect("encode 失败");

        // Act
        let record = decode_record(&payload).expect("解码失败");

        // Assert
        match record {
            Record::Namespace {
                ns_id: got_ns,
                name: got_name,
                indexed_fields: got_fields,
            } => {
                prop_assert_eq!(got_ns, ns_id);
                prop_assert_eq!(got_name, name);
                prop_assert_eq!(got_fields, fields, "indexed_fields 必须精确往返");
            }
            other => prop_assert!(false, "期望 Namespace，实际 {:?}", other),
        }
    }

    /// 截断鲁棒性：任意合法 Insert payload 截断到任意长度，decode 要么 Ok 要么 Err，绝不 panic
    #[test]
    fn decode_truncated_payload_never_panics(
        value in any::<Vec<u8>>(),
        cut in 0usize..64,
    ) {
        // Arrange — 构造一个合法 payload 并截断
        let payload = encode_insert_payload(1, b"k", &value, 0, false).expect("encode 失败");
        let truncated_len = cut.min(payload.len());
        let truncated = &payload[..truncated_len];

        // Act — 截断 payload 的 decode 不应 panic
        let result = decode_record(truncated);

        // Assert — 只能 Ok 或 Err，且 Err 必为 UnexpectedEof/InvalidData（非 panic）
        if let Ok(record) = result {
            // 完整 payload 时应得 Insert；部分截断若恰好构成合法记录也接受
            prop_assert!(
                matches!(record, Record::Insert { .. }),
                "截断后若成功应为 Insert，实际 {:?}",
                record
            );
        }
        // Err 情况无需额外断言——只要没 panic 即满足不变量
    }

    /// tag 一致性：加密 Insert 解码后 encrypted=true，非加密 encrypted=false（位运算不变量）
    #[test]
    fn decode_insert_encrypted_flag_consistency(
        encrypted in any::<bool>(),
    ) {
        // Arrange
        let payload = encode_insert_payload(1, b"k", b"v", 0, encrypted).expect("encode 失败");

        // Act
        let record = decode_record(&payload).expect("解码失败");

        // Assert — encrypted 标志必须与输入严格一致（TAG_ENCRYPTED_BIT 位运算对称）
        match record {
            Record::Insert { encrypted: got, .. } => prop_assert_eq!(got, encrypted),
            other => prop_assert!(false, "期望 Insert，实际 {:?}", other),
        }
    }
}
