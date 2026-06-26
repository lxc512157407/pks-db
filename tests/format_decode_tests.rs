//! Bitcask format::decode 模块 AAA 精确断言测试
//!
//! 覆盖 decode_record 的全部代码路径（铁律 16/17）：
//! - 正常往返：Insert(encrypted/plain)/Remove/VLogInsert/Namespace(空/非空 indexed_fields)
//! - 主错误分支：空 payload / unknown tag
//! - read_* 截断：read_u16/u32/u64/bytes 各自的 UnexpectedEof 分支
//! - indexed_fields 5 个子分支：无 meta_len 字段 / meta_len=0 / meta_len 超声明 / 合法 JSON / 非法 JSON
//!
//! 私有 read_u16/u32/u64/bytes 通过 decode_record 间接测试（铁律 17 方案 1）。

use pks_db::storage::bitcask::format::{
    Record, TAG_INSERT, TAG_NAMESPACE, TAG_REMOVE, TAG_VLOG_INSERT, decode_record,
    encode_insert_payload, encode_namespace_payload, encode_remove_payload,
    encode_vlog_insert_payload,
};
use std::io;

// ════════════════════════════════════════════════════════════════════════
// 正常往返路径
// ════════════════════════════════════════════════════════════════════════

/// Insert payload 编解码往返，所有字段精确匹配（非加密）
#[test]
fn decode_insert_roundtrip_preserves_all_fields_plain() {
    // Arrange
    let payload = encode_insert_payload(42, b"my_key", b"my_value", 1_700_000_000, false)
        .expect("encode_insert_payload 失败");

    // Act
    let record = decode_record(&payload).expect("合法 payload 应解码成功");

    // Assert
    match record {
        Record::Insert {
            ns_id,
            key,
            value,
            expires_at,
            encrypted,
        } => {
            assert_eq!(ns_id, 42, "ns_id 应精确往返");
            assert_eq!(key, b"my_key", "key 应精确往返");
            assert_eq!(value, b"my_value", "value 应精确往返");
            assert_eq!(expires_at, 1_700_000_000, "expires_at 应精确往返");
            assert!(!encrypted, "非加密 Insert 的 encrypted 应为 false");
        }
        other => panic!("期望 Insert 变体，实际 {:?}", other),
    }
}

/// 加密 Insert 的 encrypted 标志位应正确解码为 true
#[test]
fn decode_insert_encrypted_flag_is_true_when_set() {
    // Arrange — encrypted=true
    let payload = encode_insert_payload(1, b"k", b"v", 0, true).expect("encode 失败");

    // Act
    let record = decode_record(&payload).expect("解码失败");

    // Assert
    match record {
        Record::Insert { encrypted, .. } => assert!(encrypted, "加密位应解码为 true"),
        other => panic!("期望 Insert，实际 {:?}", other),
    }
}

/// 空 key + 空 value 的 Insert 边界值应正常解码
#[test]
fn decode_insert_handles_empty_key_and_value() {
    // Arrange
    let payload = encode_insert_payload(u16::MAX, b"", b"", 0, false).expect("encode 失败");

    // Act
    let record = decode_record(&payload).expect("解码失败");

    // Assert
    match record {
        Record::Insert {
            ns_id,
            key,
            value,
            expires_at,
            ..
        } => {
            assert_eq!(ns_id, u16::MAX, "ns_id 最大值应往返");
            assert!(key.is_empty(), "key 应为空");
            assert!(value.is_empty(), "value 应为空");
            assert_eq!(expires_at, 0, "expires_at=0 应往返");
        }
        other => panic!("期望 Insert，实际 {:?}", other),
    }
}

/// Remove payload 编解码往返
#[test]
fn decode_remove_roundtrip_preserves_ns_id_and_key() {
    // Arrange
    let payload = encode_remove_payload(7, b"to_delete").expect("encode 失败");

    // Act
    let record = decode_record(&payload).expect("解码失败");

    // Assert
    match record {
        Record::Remove { ns_id, key } => {
            assert_eq!(ns_id, 7, "ns_id 应精确往返");
            assert_eq!(key, b"to_delete", "key 应精确往返");
        }
        other => panic!("期望 Remove，实际 {:?}", other),
    }
}

/// VLogInsert payload 编解码往返，所有 vLog 字段精确匹配
#[test]
fn decode_vlog_insert_roundtrip_preserves_all_fields() {
    // Arrange
    let payload = encode_vlog_insert_payload(9, b"big_key", 3, 0xDEAD_BEEF, 4096, 1_234_567)
        .expect("encode 失败");

    // Act
    let record = decode_record(&payload).expect("解码失败");

    // Assert
    match record {
        Record::VLogInsert {
            ns_id,
            key,
            vlog_segment,
            vlog_offset,
            vlog_value_len,
            expires_at,
        } => {
            assert_eq!(ns_id, 9);
            assert_eq!(key, b"big_key");
            assert_eq!(vlog_segment, 3, "vlog_segment 应精确往返");
            assert_eq!(vlog_offset, 0xDEAD_BEEF, "vlog_offset 应精确往返");
            assert_eq!(vlog_value_len, 4096, "vlog_value_len 应精确往返");
            assert_eq!(expires_at, 1_234_567);
        }
        other => panic!("期望 VLogInsert，实际 {:?}", other),
    }
}

/// Namespace payload 空 indexed_fields 往返（meta_len=0 分支）
#[test]
fn decode_namespace_roundtrip_empty_indexed_fields() {
    // Arrange
    let payload = encode_namespace_payload(5, b"users", &[]).expect("encode 失败");

    // Act
    let record = decode_record(&payload).expect("解码失败");

    // Assert
    match record {
        Record::Namespace {
            ns_id,
            name,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 5);
            assert_eq!(name, b"users");
            assert!(
                indexed_fields.is_empty(),
                "空 indexed_fields 应解码为空 Vec"
            );
        }
        other => panic!("期望 Namespace，实际 {:?}", other),
    }
}

/// Namespace payload 非空 indexed_fields 往返（serde_json 成功路径）
#[test]
fn decode_namespace_roundtrip_non_empty_indexed_fields() {
    // Arrange
    let fields = vec!["email".to_string(), "name".to_string(), "age".to_string()];
    let payload = encode_namespace_payload(2, b"accounts", &fields).expect("encode 失败");

    // Act
    let record = decode_record(&payload).expect("解码失败");

    // Assert
    match record {
        Record::Namespace {
            ns_id,
            name,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 2);
            assert_eq!(name, b"accounts");
            assert_eq!(indexed_fields, fields, "indexed_fields 应精确往返");
        }
        other => panic!("期望 Namespace，实际 {:?}", other),
    }
}

// ════════════════════════════════════════════════════════════════════════
// 主错误分支
// ════════════════════════════════════════════════════════════════════════

/// 空 payload 应返回 InvalidData("empty payload")
#[test]
fn decode_empty_payload_returns_invalid_data_error() {
    // Arrange + Act
    let result = decode_record(&[]);

    // Assert
    let err = result.expect_err("空 payload 应返回错误");
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(
        err.to_string().contains("empty payload"),
        "错误消息应包含 'empty payload'，实际 {}",
        err
    );
}

/// 未知 tag（去除加密位后）应返回 InvalidData("unknown tag")
#[test]
fn decode_unknown_tag_returns_invalid_data_error() {
    // Arrange — tag=0x05 不属于任何已知记录类型（且无加密位）
    let payload = [0x05u8];

    // Act
    let err = decode_record(&payload).expect_err("未知 tag 应返回错误");

    // Assert
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(
        err.to_string().contains("unknown tag"),
        "错误消息应包含 'unknown tag'，实际 {}",
        err
    );
}

// ════════════════════════════════════════════════════════════════════════
// read_* 截断错误分支（通过逐字节截断合法 Insert payload 精确触发）
// ════════════════════════════════════════════════════════════════════════

/// 截断到 ns_id 位置触发 read_u16 错误分支
#[test]
fn decode_insert_truncated_at_ns_id_triggers_read_u16_eof() {
    // Arrange — 完整 payload 截到只剩 tag（pos=1 时读 u16 越界）
    let full = encode_insert_payload(1, b"k", b"v", 0, false).expect("encode 失败");
    let truncated = &full[..1]; // 仅 tag

    // Act
    let err = decode_record(truncated).expect_err("截断应返回错误");

    // Assert — read_u16 的 UnexpectedEof 分支
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
}

/// 截断到 value_len 位置触发 read_u32 错误分支
#[test]
fn decode_insert_truncated_at_value_len_triggers_read_u32_eof() {
    // Arrange — 完整 payload: tag(1)+ns(2)+keylen(2)+key(1)+vallen(4)+val(1)+exp(8) = 19
    // 截到 pos=8（key 读完后），read_u32 value_len 越界
    let full = encode_insert_payload(1, b"k", b"v", 0, false).expect("encode 失败");
    assert_eq!(full.len(), 19, "测试前提：payload 布局假设");
    let truncated = &full[..8];

    // Act
    let err = decode_record(truncated).expect_err("截断应返回错误");

    // Assert — read_u32 的 UnexpectedEof 分支
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
}

/// 截断到 expires_at 位置触发 read_u64 错误分支
#[test]
fn decode_insert_truncated_at_expires_at_triggers_read_u64_eof() {
    // Arrange — 截到 pos=15（value 读完后），read_u64 expires_at 越界
    let full = encode_insert_payload(1, b"k", b"v", 0, false).expect("encode 失败");
    let truncated = &full[..15];

    // Act
    let err = decode_record(truncated).expect_err("截断应返回错误");

    // Assert — read_u64 的 UnexpectedEof 分支
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
}

/// key_len 声明超出实际数据触发 read_bytes 错误分支
#[test]
fn decode_insert_truncated_at_key_triggers_read_bytes_eof() {
    // Arrange — 构造 key_len=10 但无 key 数据
    let mut bad = vec![TAG_INSERT];
    bad.extend_from_slice(&1u16.to_le_bytes()); // ns_id
    bad.extend_from_slice(&10u16.to_le_bytes()); // key_len=10（声明）
    // 不提供 key 数据

    // Act
    let err = decode_record(&bad).expect_err("应返回错误");

    // Assert — read_bytes 的 UnexpectedEof 分支
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
}

/// VLogInsert 在 vlog_offset 字段截断触发 read_u32 错误
#[test]
fn decode_vlog_insert_truncated_triggers_read_error() {
    // Arrange — 完整 VLogInsert 截断到 vlog_offset 之前
    let full = encode_vlog_insert_payload(1, b"k", 2, 100, 200, 0).expect("encode 失败");
    // 结构: tag(1)+ns(2)+keylen(2)+key(1)+vlog_seg(2)+vlog_off(4)+vlog_len(4)+exp(8) = 24
    // 截到 pos=8（vlog_segment 读完后），read_u32 vlog_offset 越界
    let truncated = &full[..8];

    // Act
    let err = decode_record(truncated).expect_err("截断应返回错误");

    // Assert
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
}

// ════════════════════════════════════════════════════════════════════════
// Namespace indexed_fields 的 5 个子分支
// ════════════════════════════════════════════════════════════════════════

/// name 之后完全没有 meta_len 字段（pos+2 > len）→ indexed_fields 为空
#[test]
fn decode_namespace_without_meta_len_field_returns_empty_fields() {
    // Arrange — 手工构造 [tag][ns_id][name_len=0][name=空]，无 meta_len
    let mut payload = vec![TAG_NAMESPACE];
    payload.extend_from_slice(&5u16.to_le_bytes()); // ns_id
    payload.extend_from_slice(&0u16.to_le_bytes()); // name_len=0
    // 不追加 meta_len 字段 → pos=5, len=5, pos+2=7 > 5

    // Act
    let record = decode_record(&payload).expect("无 meta_len 字段不应报错");

    // Assert — 走外层 else 分支，indexed_fields 为空
    match record {
        Record::Namespace {
            ns_id,
            name,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 5);
            assert!(name.is_empty());
            assert!(
                indexed_fields.is_empty(),
                "无 meta_len 字段应得空 indexed_fields"
            );
        }
        other => panic!("期望 Namespace，实际 {:?}", other),
    }
}

/// meta_len 超出实际 payload 长度 → indexed_fields 安全降级为空（不 panic）
#[test]
fn decode_namespace_meta_len_overdeclared_safely_returns_empty() {
    // Arrange — meta_len=100 但后续无数据
    let mut payload = vec![TAG_NAMESPACE];
    payload.extend_from_slice(&1u16.to_le_bytes()); // ns_id
    payload.extend_from_slice(&0u16.to_le_bytes()); // name_len=0
    payload.extend_from_slice(&100u16.to_le_bytes()); // meta_len=100（声明超出）
    // 不提供 100 字节数据 → pos+meta_len > len

    // Act
    let record = decode_record(&payload).expect("超声明 meta_len 不应报错");

    // Assert — 走内层 else 分支（meta_len>0 但 pos+meta_len>len）
    match record {
        Record::Namespace { indexed_fields, .. } => {
            assert!(indexed_fields.is_empty(), "meta_len 超声明时应安全降级为空");
        }
        other => panic!("期望 Namespace，实际 {:?}", other),
    }
}

/// meta_len>0 且有数据但非合法 JSON → serde_json 失败降级为空（unwrap_or_else 分支）
#[test]
fn decode_namespace_invalid_json_safely_returns_empty() {
    // Arrange — meta_len=3 但数据 [0x00,0x00,0x00] 非合法 JSON
    let bad_json = [0x00u8, 0x00, 0x00];
    let mut payload = vec![TAG_NAMESPACE];
    payload.extend_from_slice(&1u16.to_le_bytes()); // ns_id
    payload.extend_from_slice(&0u16.to_le_bytes()); // name_len=0
    payload.extend_from_slice(&(bad_json.len() as u16).to_le_bytes()); // meta_len=3
    payload.extend_from_slice(&bad_json); // 非法 JSON 数据

    // Act
    let record = decode_record(&payload).expect("非法 JSON 不应导致解码失败");

    // Assert — serde_json::from_slice 失败 → unwrap_or_else → Vec::new()
    match record {
        Record::Namespace { indexed_fields, .. } => {
            assert!(
                indexed_fields.is_empty(),
                "非法 JSON 应回退为空 indexed_fields"
            );
        }
        other => panic!("期望 Namespace，实际 {:?}", other),
    }
}

/// meta_len=0 显式字段 → indexed_fields 为空（与无字段分支区分）
#[test]
fn decode_namespace_explicit_zero_meta_len_returns_empty() {
    // Arrange — 用 encode_namespace_payload(空 fields) 生成 meta_len=0 的显式字段
    let payload = encode_namespace_payload(3, b"t", &[]).expect("encode 失败");

    // Act
    let record = decode_record(&payload).expect("解码失败");

    // Assert — 走 meta_len>0 为 false 的内层 else 分支
    match record {
        Record::Namespace {
            ns_id,
            name,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 3);
            assert_eq!(name, b"t");
            assert!(indexed_fields.is_empty());
        }
        other => panic!("期望 Namespace，实际 {:?}", other),
    }
}
