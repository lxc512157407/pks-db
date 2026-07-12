/// 扩展数据与边界条件测试
///
/// 覆盖大 key/value、最大值边界、特殊字符、Unicode、
/// 二进制数据、截断 payload、加密标志等场景。
use std::io;

use pks_db::storage::bitcask::format::{TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_DELETE, TAG_UPDATE, TAG_NAMESPACE};
use pks_db::storage::bitcask::format::{
    decode_record, encode_frame, encode_insert_payload, encode_namespace_payload,
    encode_remove_payload, encode_vlog_insert_payload, read_frame, Record,
};

#[test]
fn test_large_key_value_roundtrip() {
    let key = vec![0xABu8; u16::MAX as usize];
    let value = vec![0xCDu8; 64 * 1024];
    let payload = encode_insert_payload(99, &key, &value, 123456, false).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Insert {
            ns_id,
            key: k,
            value: v,
            expires_at,
            encrypted,
        } => {
            assert_eq!(ns_id, 99);
            assert_eq!(k.len(), u16::MAX as usize);
            assert!(k.iter().all(|&b| b == 0xAB));
            assert_eq!(v.len(), 64 * 1024);
            assert!(v.iter().all(|&b| b == 0xCD));
            assert_eq!(expires_at, 123456);
            assert!(!encrypted);
        }
        _ => panic!("expected Insert"),
    }

    let mut buf = Vec::new();
    encode_frame(&mut buf, &payload);
    let mut offset = 0u64;
    let mut cursor = std::io::Cursor::new(&buf);
    let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
    assert_eq!(dec, payload);
}

#[test]
fn test_namespace_with_empty_name() {
    let payload = encode_namespace_payload(0, b"", &[]).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Namespace {
            ns_id,
            name,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 0);
            assert_eq!(name, b"");
            assert!(indexed_fields.is_empty());
        }
        _ => panic!("expected Namespace"),
    }
}

#[test]
fn test_vlog_insert_max_values() {
    let payload =
        encode_vlog_insert_payload(u16::MAX, b"max", u16::MAX, u32::MAX, u32::MAX, 0).unwrap();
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
            assert_eq!(ns_id, u16::MAX);
            assert_eq!(key, b"max");
            assert_eq!(vlog_segment, u16::MAX);
            assert_eq!(vlog_offset, u32::MAX);
            assert_eq!(vlog_value_len, u32::MAX);
            assert_eq!(expires_at, 0);
        }
        _ => panic!("expected VLogInsert"),
    }
}

#[test]
fn test_insert_max_expires_at() {
    let payload = encode_insert_payload(0, b"k", b"v", u64::MAX, false).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Insert { expires_at, .. } => {
            assert_eq!(expires_at, u64::MAX);
        }
        _ => panic!("expected Insert"),
    }
}

#[test]
fn test_insert_empty_value_roundtrip() {
    let payload = encode_insert_payload(1, b"key", b"", 100, false).unwrap();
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
            assert_eq!(key, b"key");
            assert_eq!(value, b"");
            assert_eq!(expires_at, 100);
            assert!(!encrypted);
        }
        _ => panic!("expected Insert"),
    }
}

#[test]
fn test_insert_empty_key_roundtrip() {
    let payload = encode_insert_payload(0, b"", b"some_value", 0, false).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Insert {
            ns_id, key, value, ..
        } => {
            assert_eq!(ns_id, 0);
            assert_eq!(key, b"");
            assert_eq!(value, b"some_value");
        }
        _ => panic!("expected Insert"),
    }
}

#[test]
fn test_insert_special_chars_in_key_and_value() {
    let key = b"key\nwith\ttabs\0and\"quotes";
    let value = b"value\x01\x02\x03\xff\xfe";
    let payload = encode_insert_payload(10, key, value, 999, false).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Insert {
            ns_id,
            key: k,
            value: v,
            expires_at,
            ..
        } => {
            assert_eq!(ns_id, 10);
            assert_eq!(k, key);
            assert_eq!(v, value);
            assert_eq!(expires_at, 999);
        }
        _ => panic!("expected Insert"),
    }
}

#[test]
fn test_insert_unicode_key_value_roundtrip() {
    let key = "键名🔑".as_bytes();
    let value = "值：こんにちは🌍مرحبا한글".as_bytes();
    let payload = encode_insert_payload(42, key, value, 0, false).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Insert {
            ns_id,
            key: k,
            value: v,
            ..
        } => {
            assert_eq!(ns_id, 42);
            assert_eq!(k, key);
            assert_eq!(v, value);
        }
        _ => panic!("expected Insert"),
    }
}

#[test]
fn test_insert_binary_data_roundtrip() {
    let binary_value: Vec<u8> = (0u8..=255).collect();
    let payload = encode_insert_payload(5, b"bin_key", &binary_value, 42, false).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Insert { key, value, .. } => {
            assert_eq!(key, b"bin_key");
            assert_eq!(value.len(), 256);
            assert_eq!(value, binary_value.as_slice());
        }
        _ => panic!("expected Insert"),
    }
}

#[test]
fn test_insert_max_u16_key_length_boundary() {
    let key = vec![0xAAu8; u16::MAX as usize];
    let value = b"v";
    let payload = encode_insert_payload(1, &key, value, 0, false).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Insert {
            key: k, value: v, ..
        } => {
            assert_eq!(k.len(), u16::MAX as usize);
            assert!(k.iter().all(|&b| b == 0xAA));
            assert_eq!(v, b"v");
        }
        _ => panic!("expected Insert"),
    }
}

#[test]
fn test_remove_with_special_chars_key() {
    let key = b"path/to/file\0.json\x0a";
    let payload = encode_remove_payload(255, key).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Remove { ns_id, key: k } => {
            assert_eq!(ns_id, 255);
            assert_eq!(k, key);
        }
        _ => panic!("expected Remove"),
    }
}

#[test]
fn test_namespace_many_indexed_fields_roundtrip() {
    let fields: Vec<String> = (0..50).map(|i| format!("field_{:04}", i)).collect();
    let payload = encode_namespace_payload(200, b"large_ns", &fields).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Namespace {
            ns_id,
            name,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 200);
            assert_eq!(name, b"large_ns");
            assert_eq!(indexed_fields.len(), 50);
            assert_eq!(indexed_fields[0], "field_0000");
            assert_eq!(indexed_fields[49], "field_0049");
        }
        _ => panic!("expected Namespace"),
    }
}

#[test]
fn test_namespace_unicode_name_roundtrip() {
    let name = "用户集合".as_bytes();
    let fields = vec!["邮箱".to_string(), "手机号".to_string()];
    let payload = encode_namespace_payload(10, name, &fields).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::Namespace {
            ns_id,
            name: n,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 10);
            assert_eq!(n, name);
            assert_eq!(indexed_fields, vec!["邮箱", "手机号"]);
        }
        _ => panic!("expected Namespace"),
    }
}

#[test]
fn test_vlog_insert_special_chars_key() {
    let key = b"segment/001\x00\x01\xff";
    let payload = encode_vlog_insert_payload(0, key, 0, 0, 0, u64::MAX).unwrap();
    let record = decode_record(&payload).unwrap();
    match record {
        Record::VLogInsert {
            ns_id,
            key: k,
            vlog_segment,
            vlog_offset,
            vlog_value_len,
            expires_at,
        } => {
            assert_eq!(ns_id, 0);
            assert_eq!(k, key);
            assert_eq!(vlog_segment, 0);
            assert_eq!(vlog_offset, 0);
            assert_eq!(vlog_value_len, 0);
            assert_eq!(expires_at, u64::MAX);
        }
        _ => panic!("expected VLogInsert"),
    }
}

#[test]
fn test_truncated_payload_in_record_decode() {
    let mut truncated = vec![TAG_INSERT];
    truncated.extend_from_slice(&1u16.to_le_bytes());
    let result = decode_record(&truncated);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
}

#[test]
fn test_truncated_namespace_in_indexed_fields() {
    let mut payload = Vec::new();
    payload.push(TAG_NAMESPACE);
    payload.extend_from_slice(&1u16.to_le_bytes());
    payload.extend_from_slice(&0u16.to_le_bytes());
    payload.extend_from_slice(&10u16.to_le_bytes());
    payload.extend_from_slice(&[0x01, 0x02, 0x03]);

    let record = decode_record(&payload).unwrap();
    match record {
        Record::Namespace { indexed_fields, .. } => {
            assert!(indexed_fields.is_empty());
        }
        _ => panic!("expected Namespace"),
    }
}

#[test]
fn test_encrypted_flag_preserved_across_types() {
    let payload = encode_insert_payload(1, b"k", b"v", 0, true).unwrap();
    assert_eq!(payload[0], TAG_INSERT | TAG_ENCRYPTED_BIT);

    let record = decode_record(&payload).unwrap();
    match record {
        Record::Insert { encrypted, .. } => assert!(encrypted),
        _ => panic!("expected Insert"),
    }

    let payload2 = encode_insert_payload(1, b"k", b"v", 0, false).unwrap();
    assert_eq!(payload2[0], TAG_INSERT);
    assert_eq!(payload2[0] & TAG_ENCRYPTED_BIT, 0);
}
