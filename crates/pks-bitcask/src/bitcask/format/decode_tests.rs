//! format/decode.rs 补测（基线 30%）：decode_record 四分支 + 错误分支
//! 与 encode.rs 的 encode_* 系列做编解码往返。

use crate::bitcask::format::decode::decode_record;
use crate::bitcask::format::encode::{
    encode_insert_payload, encode_namespace_payload, encode_remove_payload,
    encode_vlog_insert_payload,
};

mod decode_record_tests {
    use super::*;

    #[test]
    fn insert_roundtrip_with_expiry() {
        let payload = encode_insert_payload(5, b"key-a", b"value-a", 999, false).unwrap();
        match decode_record(&payload).unwrap() {
            crate::bitcask::format::decode::Record::Insert {
                ns_id,
                key,
                value,
                expires_at,
                encrypted,
            } => {
                assert_eq!(ns_id, 5);
                assert_eq!(key, b"key-a");
                assert_eq!(value, b"value-a");
                assert_eq!(expires_at, 999);
                assert!(!encrypted);
            }
            _ => panic!("应为 Insert"),
        }
    }

    #[test]
    fn insert_roundtrip_encrypted_flag() {
        let payload = encode_insert_payload(1, b"k", b"v", 0, true).unwrap();
        match decode_record(&payload).unwrap() {
            crate::bitcask::format::decode::Record::Insert { encrypted, .. } => {
                assert!(encrypted, "加密标记应保留");
            }
            _ => panic!("应为 Insert"),
        }
    }

    #[test]
    fn remove_roundtrip() {
        let payload = encode_remove_payload(9, b"del-key").unwrap();
        match decode_record(&payload).unwrap() {
            crate::bitcask::format::decode::Record::Remove { ns_id, key } => {
                assert_eq!(ns_id, 9);
                assert_eq!(key, b"del-key");
            }
            _ => panic!("应为 Remove"),
        }
    }

    #[test]
    fn vlog_insert_roundtrip() {
        let payload =
            encode_vlog_insert_payload(2, b"big-key", 3, 8192, 65536, 424242).unwrap();
        match decode_record(&payload).unwrap() {
            crate::bitcask::format::decode::Record::VLogInsert {
                ns_id,
                key,
                vlog_segment,
                vlog_offset,
                vlog_value_len,
                expires_at,
            } => {
                assert_eq!(ns_id, 2);
                assert_eq!(key, b"big-key");
                assert_eq!(vlog_segment, 3);
                assert_eq!(vlog_offset, 8192);
                assert_eq!(vlog_value_len, 65536);
                assert_eq!(expires_at, 424242);
            }
            _ => panic!("应为 VLogInsert"),
        }
    }

    #[test]
    fn namespace_roundtrip() {
        let payload = encode_namespace_payload(4, b"my-ns", &[]).unwrap();
        match decode_record(&payload).unwrap() {
            crate::bitcask::format::decode::Record::Namespace { ns_id, name, .. } => {
                assert_eq!(ns_id, 4);
                assert_eq!(name, b"my-ns");
            }
            _ => panic!("应为 Namespace"),
        }
    }

    #[test]
    fn empty_and_garbage_payloads_are_err() {
        assert!(decode_record(&[]).is_err());
        assert!(decode_record(&[0x7F]).is_err(), "未知 tag 应报错");
    }

    /// 截断防护：各类型在关键字段截断时报 InvalidData 而非 panic
    #[test]
    fn truncated_payloads_are_err() {
        let full_insert = encode_insert_payload(1, b"key", b"value", 5, false).unwrap();
        for cut in [1, 3, 5, 8, full_insert.len() - 9] {
            assert!(decode_record(&full_insert[..cut]).is_err(), "截断到 {} 应报错", cut);
        }
        let full_vlog = encode_vlog_insert_payload(1, b"kk", 1, 2, 3, 4).unwrap();
        for cut in [1, 5, 10, 15] {
            assert!(decode_record(&full_vlog[..cut]).is_err(), "截断到 {} 应报错", cut);
        }
    }
}
