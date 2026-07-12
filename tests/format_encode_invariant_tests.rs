//! Bitcask format::encode 模块 proptest 不变量测试
//!
//! 验证 encode_* 的不变量（铁律 16/17）：
//! - encode_frame 长度守恒：总长 == header + payload + crc
//! - encode_frame CRC 完备性：尾部 CRC == crc32(header + payload)
//! - encode_insert 长度守恒 + tag 加密位对称性
//! - encode_remove / encode_vlog_insert 长度守恒
//! - encode_namespace 空/非空 fields 长度守恒
//! - 与 decode 的编解码往返一致性（encode 端契约）

use pks_db::storage::bitcask::format::{FRAME_HEADER_SIZE, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_DELETE, TAG_UPDATE, TAG_REMOVE, TAG_VLOG_INSERT, TAG_NAMESPACE, MAGIC, PAYLOAD_OFFSET};
use pks_db::storage::bitcask::format::{
    FRAME_HEADER_SIZE, TAG_ENCRYPTED_BIT, TAG_INSERT, decode_record, encode_frame,
    encode_insert_payload, encode_namespace_payload, encode_remove_payload,
    encode_vlog_insert_payload,
};
use proptest::prelude::*;

proptest! {
    /// encode_frame 总长度守恒：header(8) + payload + crc(4)
    #[test]
    fn encode_frame_length_is_header_payload_crc(
        payload in any::<Vec<u8>>(),
    ) {
        // Arrange
        let mut buf = Vec::new();

        // Act
        encode_frame(&mut buf, &payload).expect("encode_frame 失败");

        // Assert
        prop_assert_eq!(
            buf.len(),
            FRAME_HEADER_SIZE + payload.len() + 4,
            "总长必须 == header + payload + crc"
        );
    }

    /// encode_frame CRC 完备性：尾部 4 字节 == crc32(除尾部外的全部字节)
    #[test]
    fn encode_frame_crc_covers_header_and_payload(
        payload in any::<Vec<u8>>(),
    ) {
        // Arrange
        let mut buf = Vec::new();

        // Act
        encode_frame(&mut buf, &payload).expect("encode_frame 失败");

        // Assert
        let crc_off = buf.len() - 4;
        let expected = crc32fast::hash(&buf[..crc_off]);
        let actual = u32::from_le_bytes([
            buf[crc_off],
            buf[crc_off + 1],
            buf[crc_off + 2],
            buf[crc_off + 3],
        ]);
        prop_assert_eq!(actual, expected, "CRC 必须覆盖 header + payload");
    }

    /// encode_insert 长度守恒：tag(1)+ns(2)+keylen(2)+key+vallen(4)+val+exp(8)
    #[test]
    fn encode_insert_length_invariant(
        key in any::<Vec<u8>>(),
        value in any::<Vec<u8>>(),
        encrypted in any::<bool>(),
    ) {
        // Arrange + Act
        let payload = encode_insert_payload(1, &key, &value, 0, encrypted).expect("encode 失败");

        // Assert
        let expected_len = 1 + 2 + 2 + key.len() + 4 + value.len() + 8;
        prop_assert_eq!(payload.len(), expected_len, "Insert payload 长度必须守恒");
    }

    /// encode_insert 加密位对称性：encrypted=true 时 tag 含加密位，false 时不含
    #[test]
    fn encode_insert_encrypted_tag_symmetry(
        encrypted in any::<bool>(),
    ) {
        // Arrange + Act
        let payload = encode_insert_payload(1, b"k", b"v", 0, encrypted).expect("encode 失败");

        // Assert
        let tag = payload[0];
        prop_assert_eq!(
            tag & !TAG_ENCRYPTED_BIT,
            TAG_INSERT,
            "去除加密位后必须等于 TAG_INSERT"
        );
        let has_bit = (tag & TAG_ENCRYPTED_BIT) != 0;
        prop_assert_eq!(has_bit, encrypted, "加密位必须与 encrypted 输入严格一致");
    }

    /// encode_remove 长度守恒：tag(1)+ns(2)+keylen(2)+key
    #[test]
    fn encode_remove_length_invariant(
        key in any::<Vec<u8>>(),
    ) {
        // Arrange + Act
        let payload = encode_remove_payload(1, &key).expect("encode 失败");

        // Assert
        prop_assert_eq!(payload.len(), 1 + 2 + 2 + key.len(), "Remove payload 长度必须守恒");
    }

    /// encode_vlog_insert 长度守恒：tag(1)+ns(2)+keylen(2)+key+seg(2)+off(4)+len(4)+exp(8)
    #[test]
    fn encode_vlog_insert_length_invariant(
        key in any::<Vec<u8>>(),
    ) {
        // Arrange + Act
        let payload = encode_vlog_insert_payload(1, &key, 2, 3, 4, 5).expect("encode 失败");

        // Assert
        prop_assert_eq!(payload.len(), 1 + 2 + 2 + key.len() + 2 + 4 + 4 + 8, "VLogInsert 长度必须守恒");
    }

    /// encode_namespace 空 fields 时 meta_len=0（不追加 JSON）
    #[test]
    fn encode_namespace_empty_fields_meta_zero(
        name in any::<Vec<u8>>(),
    ) {
        // Arrange + Act
        let payload = encode_namespace_payload(1, &name, &[]).expect("encode 失败");

        // Assert — meta_len 字段在 name 之后
        let meta_off = 1 + 2 + 2 + name.len();
        let meta_len = u16::from_le_bytes([payload[meta_off], payload[meta_off + 1]]);
        prop_assert_eq!(meta_len, 0, "空 fields 时 meta_len 必须为 0");
    }

    /// encode_namespace 非空 fields 时 meta 区为合法 JSON 且可被 decode 还原
    #[test]
    fn encode_namespace_meta_roundtrips_through_decode(
        name in "[a-z]{1,8}".prop_map(|s| s.into_bytes()),
        fields in proptest::collection::vec("[a-z]{1,8}", 1..8),
    ) {
        // Arrange + Act — encode 然后 decode
        let payload = encode_namespace_payload(1, &name, &fields).expect("encode 失败");
        let record = decode_record(&payload).expect("合法 namespace payload 必须可解码");

        // Assert — indexed_fields 必须精确还原（encode↔decode 闭环不变量）
        use pks_db::storage::bitcask::format::Record;
        match record {
            Record::Namespace { indexed_fields, .. } => {
                prop_assert_eq!(indexed_fields, fields, "indexed_fields 必须 encode→decode 精确往返");
            }
            other => prop_assert!(false, "期望 Namespace，实际 {:?}", other),
        }
    }
}
