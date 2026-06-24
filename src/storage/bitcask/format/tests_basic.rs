//! 基础编解码往返测试
//!
//! 覆盖 Insert、Remove、Namespace、VLogInsert 的基本编解码往返，
//! 以及空 payload、未知 tag 等错误路径。

use std::io;

use super::constants::*;
use super::*;

#[test]
fn test_insert_roundtrip() {
    let payload = encode_insert_payload(1, b"hello", b"world", 0, false).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Insert {
            ns_id,
            key,
            value,
            expires_at,
            encrypted,
        } => {
            assert_eq!(ns_id, 1);
            assert_eq!(key, b"hello");
            assert_eq!(value, b"world");
            assert_eq!(expires_at, 0);
            assert!(!encrypted);
        }
        _ => panic!("expected Insert"),
    }
}

#[test]
fn test_frame_roundtrip() {
    let payload = encode_insert_payload(42, b"key", b"value", 12345, false).unwrap();
    let mut buf = Vec::new();
    encode_frame(&mut buf, &payload).unwrap();

    let mut offset = 0u64;
    let mut cursor = std::io::Cursor::new(&buf);
    let (decoded_payload, payload_offset) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();

    assert_eq!(payload_offset, FRAME_HEADER_SIZE as u64);
    assert_eq!(decoded_payload, payload);

    let record = decode_record(&decoded_payload).unwrap();
    match record {
        Record::Insert {
            ns_id,
            key,
            value,
            expires_at,
            ..
        } => {
            assert_eq!(ns_id, 42);
            assert_eq!(key, b"key");
            assert_eq!(value, b"value");
            assert_eq!(expires_at, 12345);
        }
        _ => panic!("expected Insert"),
    }
}

#[test]
fn l29_frame_payload_len_rejects_u32_overflow() {
    let err = super::encode::checked_frame_payload_len(u32::MAX as usize + 1)
        .expect_err("oversized frame payload must be rejected");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(err.to_string().contains("payload length exceeds"));
}

#[test]
fn test_remove_roundtrip() {
    let payload = encode_remove_payload(5, b"del_key").unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Remove { ns_id, key } => {
            assert_eq!(ns_id, 5);
            assert_eq!(key, b"del_key");
        }
        _ => panic!("expected Remove"),
    }
}

#[test]
fn test_namespace_roundtrip() {
    let payload = encode_namespace_payload(100, b"users", &[]).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Namespace {
            ns_id,
            name,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 100);
            assert_eq!(name, b"users");
            assert!(indexed_fields.is_empty());
        }
        _ => panic!("expected Namespace"),
    }
}

#[test]
fn test_namespace_with_indexed_fields_roundtrip() {
    let fields = vec!["status".to_string(), "city".to_string()];
    let payload = encode_namespace_payload(1, b"users", &fields).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Namespace {
            ns_id,
            name,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 1);
            assert_eq!(name, b"users");
            assert_eq!(indexed_fields, vec!["status", "city"]);
        }
        _ => panic!("expected Namespace"),
    }
}

#[test]
fn test_space_savings() {
    let payload = encode_insert_payload(0, b"", b"", 0, false).unwrap();
    assert_eq!(payload.len(), 17);
}

#[test]
fn test_encrypted_insert_roundtrip() {
    let payload = encode_insert_payload(7, b"secret_key", b"secret_val", 99999, true).unwrap();
    assert_ne!(payload[0] & TAG_ENCRYPTED_BIT, 0);
    assert_eq!(payload[0], TAG_INSERT | TAG_ENCRYPTED_BIT);

    let record = decode_record(&payload).unwrap();
    match record {
        Record::Insert {
            ns_id,
            key,
            value,
            expires_at,
            encrypted,
        } => {
            assert_eq!(ns_id, 7);
            assert_eq!(key, b"secret_key");
            assert_eq!(value, b"secret_val");
            assert_eq!(expires_at, 99999);
            assert!(encrypted);
        }
        _ => panic!("expected encrypted Insert"),
    }
}

#[test]
fn test_vlog_insert_roundtrip() {
    let payload = encode_vlog_insert_payload(10, b"big_key", 42, 1024, 65536, 50000).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::VLogInsert {
            ns_id,
            key,
            vlog_segment,
            vlog_offset,
            vlog_value_len,
            expires_at,
        } => {
            assert_eq!(ns_id, 10);
            assert_eq!(key, b"big_key");
            assert_eq!(vlog_segment, 42);
            assert_eq!(vlog_offset, 1024);
            assert_eq!(vlog_value_len, 65536);
            assert_eq!(expires_at, 50000);
        }
        _ => panic!("expected VLogInsert"),
    }
}

#[test]
fn test_empty_payload_decode_returns_error() {
    let result = decode_record(&[]);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("empty payload"));
}

#[test]
fn test_unknown_tag_returns_error() {
    let payload = vec![0xFE];
    let result = decode_record(&payload);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("unknown tag"));
}
