//! bitcask/format/encode.rs 专项覆盖测试（第十七轮）
//!
//! 目标：覆盖 encode_frame / encode_insert_payload / encode_remove_payload /
//! encode_vlog_insert_payload / encode_namespace_payload 的全部 public 分支，
//! 包括正常路径、加密/非加密 tag 分支、空输入边界、超长错误路径，
//! 并通过 decode_record round-trip 验证编码正确性。

use pks_db::storage::bitcask::format::{FRAME_HEADER_SIZE, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_DELETE, TAG_UPDATE, TAG_REMOVE, TAG_VLOG_INSERT, TAG_NAMESPACE, MAGIC, PAYLOAD_OFFSET};
use pks_db::storage::bitcask::format::Record;
use pks_db::storage::bitcask::format::{
    MAGIC, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_NAMESPACE, TAG_REMOVE, TAG_VLOG_INSERT,
    decode_record, encode_frame, encode_insert_payload, encode_namespace_payload,
    encode_remove_payload, encode_vlog_insert_payload,
};

// ── encode_frame ─────────────────────────────────────────────────────────

/// 验证 encode_frame 写入的完整字节布局：MAGIC + payload_len(u32 LE) + payload + CRC32(u32 LE)
#[test]
fn encode_frame_writes_full_layout() {
    let mut buf = Vec::new();
    let payload = [0xDE, 0xAD, 0xBE, 0xEF];
    encode_frame(&mut buf, &payload).expect("帧编码失败");

    // 总长度：4 (MAGIC) + 4 (payload_len) + 4 (payload) + 4 (CRC) = 16
    assert_eq!(buf.len(), 16, "帧总长度应为 16 字节");

    // MAGIC (小端)
    assert_eq!(&buf[0..4], &MAGIC.to_le_bytes(), "MAGIC 字节应匹配");
    // payload_len == 4 (小端)
    assert_eq!(&buf[4..8], &4u32.to_le_bytes(), "payload_len 应为 4");
    // payload 原样
    assert_eq!(&buf[8..12], &payload, "payload 应原样写入");
    // CRC32 非零（具体值由 crc32fast 决定，这里只校验存在性）
    assert_ne!(&buf[12..16], &[0u8; 4], "CRC32 不应全为零");
}

/// 验证 encode_frame 的 CRC32 与 crc32fast::hash(MAGIC+payload_len+payload) 一致
#[test]
fn encode_frame_crc_matches_crc32fast() {
    let mut buf = Vec::new();
    let payload = b"hello pks-db";
    encode_frame(&mut buf, payload).expect("帧编码失败");

    let expected_crc = crc32fast::hash(&buf[0..buf.len() - 4]);
    // CRC 在帧末尾 4 字节，用动态偏移避免硬编码错误
    let crc_end = buf.len();
    let crc_start = crc_end - 4;
    let stored_crc = u32::from_le_bytes(buf[crc_start..crc_end].try_into().unwrap());
    assert_eq!(stored_crc, expected_crc, "存储的 CRC32 应与独立计算一致");
}

/// 验证 encode_frame 在 buf 已有内容时是追加而非覆盖
#[test]
fn encode_frame_appends_to_existing_buffer() {
    let mut buf = vec![0xAA, 0xBB, 0xCC];
    let original_len = buf.len();
    encode_frame(&mut buf, b"xyz").expect("帧编码失败");
    // 前缀保留
    assert_eq!(&buf[0..original_len], &[0xAA, 0xBB, 0xCC], "原有前缀应保留");
    // 追加的帧长度：4 + 4 + 3 + 4 = 15
    assert_eq!(buf.len(), original_len + 15, "追加帧长度应为 15");
}

/// 验证 encode_frame 对空 payload 也能正确编码（边界值）
#[test]
fn encode_frame_empty_payload() {
    let mut buf = Vec::new();
    encode_frame(&mut buf, &[]).expect("空 payload 帧编码失败");
    // 4 (MAGIC) + 4 (payload_len=0) + 0 + 4 (CRC) = 12
    assert_eq!(buf.len(), 12, "空 payload 帧长度应为 12");
    let payload_len = u32::from_le_bytes(buf[4..8].try_into().unwrap());
    assert_eq!(payload_len, 0, "空 payload 的 payload_len 应为 0");
    // CRC32 仍然写入（非零，因为 MAGIC 和 len 字段参与哈希）
    let crc = u32::from_le_bytes(buf[8..12].try_into().unwrap());
    assert_eq!(
        crc,
        crc32fast::hash(&buf[0..8]),
        "CRC 应覆盖 MAGIC+payload_len"
    );
}

// ── encode_insert_payload ────────────────────────────────────────────────

/// 验证非加密 Insert payload 的字节布局
#[test]
fn encode_insert_payload_plain_layout() {
    let payload = encode_insert_payload(0x1234, b"k1", b"v1", 0xDEAD_BEEF, false)
        .expect("非加密 Insert 编码失败");
    // 布局：[tag:1][ns_id:2][key_len:2][key:2][value_len:4][value:2][expires_at:8]
    // 总长度 = 1 + 2 + 2 + 2 + 4 + 2 + 8 = 21
    assert_eq!(payload.len(), 21, "Insert payload 长度应为 21");
    assert_eq!(payload[0], TAG_INSERT, "tag 应为 TAG_INSERT（无加密位）");
    assert_eq!(payload[0] & TAG_ENCRYPTED_BIT, 0, "加密位应为 0");
    assert_eq!(&payload[1..3], &0x1234u16.to_le_bytes(), "ns_id 应匹配");
    assert_eq!(&payload[3..5], &2u16.to_le_bytes(), "key_len 应为 2");
    assert_eq!(&payload[5..7], b"k1", "key 应匹配");
    assert_eq!(&payload[7..11], &2u32.to_le_bytes(), "value_len 应为 2");
    assert_eq!(&payload[11..13], b"v1", "value 应匹配");
    assert_eq!(
        &payload[13..21],
        &0xDEAD_BEEFu64.to_le_bytes(),
        "expires_at 应匹配"
    );
}

/// 验证加密 Insert payload 的 tag 高位被置 1
#[test]
fn encode_insert_payload_encrypted_sets_tag_bit() {
    let payload = encode_insert_payload(1, b"k", b"v", 0, true).expect("加密 Insert 编码失败");
    assert_eq!(
        payload[0],
        TAG_INSERT | TAG_ENCRYPTED_BIT,
        "tag 应为 TAG_INSERT|TAG_ENCRYPTED_BIT"
    );
    assert_ne!(payload[0] & TAG_ENCRYPTED_BIT, 0, "加密位应被置 1");
}

/// 验证 Insert payload 编码后可通过 decode_record 还原（round-trip）
#[test]
fn encode_insert_payload_roundtrip_via_decode() {
    let key = b"roundtrip-key";
    let value = b"roundtrip-value";
    let expires_at: u64 = 1_700_000_000;
    let payload =
        encode_insert_payload(42, key, value, expires_at, false).expect("round-trip 编码失败");
    match decode_record(&payload).expect("解码失败") {
        Record::Insert {
            ns_id,
            key: k,
            value: v,
            expires_at: exp,
            encrypted,
        } => {
            assert_eq!(ns_id, 42, "ns_id 应还原");
            assert_eq!(k, key, "key 应还原");
            assert_eq!(v, value, "value 应还原");
            assert_eq!(exp, expires_at, "expires_at 应还原");
            assert!(!encrypted, "encrypted 应为 false");
        }
        other => panic!("期望 Insert 记录，实际: {:?}", other),
    }
}

/// 验证加密 Insert round-trip 时 encrypted 标志被还原
#[test]
fn encode_insert_payload_encrypted_roundtrip() {
    let payload =
        encode_insert_payload(7, b"ek", b"ev", 99, true).expect("加密 round-trip 编码失败");
    match decode_record(&payload).expect("解码失败") {
        Record::Insert { encrypted, .. } => assert!(encrypted, "encrypted 应为 true"),
        other => panic!("期望 Insert 记录，实际: {:?}", other),
    }
}

/// 验证空 key 和空 value 的边界情况
#[test]
fn encode_insert_payload_zero_length_key_value() {
    let payload = encode_insert_payload(0, b"", b"", 0, false).expect("空 key/value 编码失败");
    assert_eq!(
        payload.len(),
        1 + 2 + 2 + 0 + 4 + 0 + 8,
        "空 key/value 应省略 body"
    );
    let rec = decode_record(&payload).expect("解码失败");
    match rec {
        Record::Insert { key, value, .. } => {
            assert!(key.is_empty(), "key 应为空");
            assert!(value.is_empty(), "value 应为空");
        }
        other => panic!("期望 Insert 记录，实际: {:?}", other),
    }
}

/// 验证 key 超过 u16::MAX 时返回 ValidationError（错误路径）
#[test]
fn encode_insert_payload_key_too_long() {
    let too_long_key = vec![0u8; (u16::MAX as usize) + 1];
    let result = encode_insert_payload(1, &too_long_key, b"v", 0, false);
    assert!(result.is_err(), "超长 key 应返回错误");
    let err = result.unwrap_err();
    let msg = format!("{}", err);
    assert!(
        msg.contains("key too long"),
        "错误消息应包含 'key too long'，实际: {}",
        msg
    );
}

// ── encode_remove_payload ────────────────────────────────────────────────

/// 验证 Remove payload 字节布局
#[test]
fn encode_remove_payload_layout() {
    let payload = encode_remove_payload(0x55, b"rm-key").expect("Remove 编码失败");
    // [tag:1][ns_id:2][key_len:2][key:6]
    assert_eq!(payload.len(), 1 + 2 + 2 + 6, "Remove payload 长度应为 11");
    assert_eq!(payload[0], TAG_REMOVE, "tag 应为 TAG_REMOVE");
    assert_eq!(&payload[1..3], &0x55u16.to_le_bytes(), "ns_id 应匹配");
    assert_eq!(&payload[3..5], &6u16.to_le_bytes(), "key_len 应为 6");
    assert_eq!(&payload[5..11], b"rm-key", "key 应匹配");
}

/// 验证 Remove round-trip
#[test]
fn encode_remove_payload_roundtrip_via_decode() {
    let payload = encode_remove_payload(99, b"to-remove").expect("Remove 编码失败");
    match decode_record(&payload).expect("解码失败") {
        Record::Remove { ns_id, key } => {
            assert_eq!(ns_id, 99, "ns_id 应还原");
            assert_eq!(key, b"to-remove", "key 应还原");
        }
        other => panic!("期望 Remove 记录，实际: {:?}", other),
    }
}

/// 验证 Remove 空 key 边界
#[test]
fn encode_remove_payload_empty_key() {
    let payload = encode_remove_payload(0, b"").expect("空 key Remove 编码失败");
    assert_eq!(payload.len(), 1 + 2 + 2, "空 key Remove 长度应为 5");
    match decode_record(&payload).expect("解码失败") {
        Record::Remove { key, .. } => assert!(key.is_empty(), "key 应为空"),
        other => panic!("期望 Remove 记录，实际: {:?}", other),
    }
}

/// 验证 Remove key 超长错误路径
#[test]
fn encode_remove_payload_key_too_long() {
    let too_long_key = vec![0u8; (u16::MAX as usize) + 1];
    let result = encode_remove_payload(1, &too_long_key);
    assert!(result.is_err(), "超长 key 应返回错误");
    let msg = format!("{}", result.unwrap_err());
    assert!(
        msg.contains("key too long"),
        "错误消息应包含 'key too long'，实际: {}",
        msg
    );
}

// ── encode_vlog_insert_payload ───────────────────────────────────────────

/// 验证 VLogInsert payload 字节布局
#[test]
fn encode_vlog_insert_payload_layout() {
    let payload = encode_vlog_insert_payload(0x1234, b"vk", 0xAB, 0xCD_EF, 0x11_22_33, 0xDEAD)
        .expect("VLogInsert 编码失败");
    // [tag:1][ns_id:2][key_len:2][key:2][vlog_segment:2][vlog_offset:4][vlog_value_len:4][expires_at:8]
    // 总长度 = 1 + 2 + 2 + 2 + 2 + 4 + 4 + 8 = 25
    assert_eq!(payload.len(), 25, "VLogInsert payload 长度应为 25");
    assert_eq!(payload[0], TAG_VLOG_INSERT, "tag 应为 TAG_VLOG_INSERT");
    assert_eq!(&payload[1..3], &0x1234u16.to_le_bytes(), "ns_id 应匹配");
    assert_eq!(&payload[3..5], &2u16.to_le_bytes(), "key_len 应为 2");
    assert_eq!(&payload[5..7], b"vk", "key 应匹配");
    assert_eq!(
        &payload[7..9],
        &0xABu16.to_le_bytes(),
        "vlog_segment 应匹配"
    );
    assert_eq!(
        &payload[9..13],
        &0xCD_EFu32.to_le_bytes(),
        "vlog_offset 应匹配"
    );
    assert_eq!(
        &payload[13..17],
        &0x11_22_33u32.to_le_bytes(),
        "vlog_value_len 应匹配"
    );
    assert_eq!(
        &payload[17..25],
        &0xDEADu64.to_le_bytes(),
        "expires_at 应匹配"
    );
}

/// 验证 VLogInsert round-trip
#[test]
fn encode_vlog_insert_payload_roundtrip_via_decode() {
    let payload = encode_vlog_insert_payload(3, b"bigval", 1, 0x1000, 0x2000, 1_800)
        .expect("VLogInsert round-trip 编码失败");
    match decode_record(&payload).expect("解码失败") {
        Record::VLogInsert {
            ns_id,
            key,
            vlog_segment,
            vlog_offset,
            vlog_value_len,
            expires_at,
        } => {
            assert_eq!(ns_id, 3, "ns_id 应还原");
            assert_eq!(key, b"bigval", "key 应还原");
            assert_eq!(vlog_segment, 1, "vlog_segment 应还原");
            assert_eq!(vlog_offset, 0x1000, "vlog_offset 应还原");
            assert_eq!(vlog_value_len, 0x2000, "vlog_value_len 应还原");
            assert_eq!(expires_at, 1_800, "expires_at 应还原");
        }
        other => panic!("期望 VLogInsert 记录，实际: {:?}", other),
    }
}

/// 验证 VLogInsert 空 key 边界
#[test]
fn encode_vlog_insert_payload_empty_key() {
    let payload =
        encode_vlog_insert_payload(0, b"", 0, 0, 0, 0).expect("空 key VLogInsert 编码失败");
    assert_eq!(
        payload.len(),
        1 + 2 + 2 + 0 + 2 + 4 + 4 + 8,
        "空 key VLogInsert 长度应省略 key body"
    );
}

/// 验证 VLogInsert key 超长错误路径
#[test]
fn encode_vlog_insert_payload_key_too_long() {
    let too_long_key = vec![0u8; (u16::MAX as usize) + 1];
    let result = encode_vlog_insert_payload(1, &too_long_key, 0, 0, 0, 0);
    assert!(result.is_err(), "超长 key 应返回错误");
    let msg = format!("{}", result.unwrap_err());
    assert!(
        msg.contains("key too long"),
        "错误消息应包含 'key too long'，实际: {}",
        msg
    );
}

// ── encode_namespace_payload ─────────────────────────────────────────────

/// 验证 Namespace payload 在 indexed_fields 为空时的布局
#[test]
fn encode_namespace_payload_empty_fields() {
    let payload = encode_namespace_payload(0x10, b"users", &[]).expect("Namespace 空字段编码失败");
    // [tag:1][ns_id:2][name_len:2][name:5][meta_len:2]
    // 当 indexed_fields 为空时，index_meta = Vec::new()（0 字节），meta_len=0
    assert_eq!(
        payload.len(),
        1 + 2 + 2 + 5 + 2,
        "Namespace 空字段 payload 长度应为 12"
    );
    assert_eq!(payload[0], TAG_NAMESPACE, "tag 应为 TAG_NAMESPACE");
    assert_eq!(&payload[1..3], &0x10u16.to_le_bytes(), "ns_id 应匹配");
    assert_eq!(&payload[3..5], &5u16.to_le_bytes(), "name_len 应为 5");
    assert_eq!(&payload[5..10], b"users", "name 应匹配");
    assert_eq!(&payload[10..12], &0u16.to_le_bytes(), "meta_len 应为 0");
}

/// 验证 Namespace payload 在 indexed_fields 非空时写入 JSON meta
#[test]
fn encode_namespace_payload_with_fields() {
    let fields = vec!["id".to_string(), "name".to_string()];
    let payload =
        encode_namespace_payload(1, b"docs", &fields).expect("Namespace 非空字段编码失败");
    assert_eq!(payload[0], TAG_NAMESPACE, "tag 应为 TAG_NAMESPACE");
    let meta_len = u16::from_le_bytes(
        payload[1 + 2 + 2 + 4..1 + 2 + 2 + 4 + 2]
            .try_into()
            .unwrap(),
    );
    assert!(meta_len > 0, "meta_len 应大于 0（有字段）");
    // 验证 meta 是合法 JSON
    let meta_start = 1 + 2 + 2 + 4 + 2;
    let meta_end = meta_start + meta_len as usize;
    let parsed: Vec<String> =
        serde_json::from_slice(&payload[meta_start..meta_end]).expect("index_meta 应为合法 JSON");
    assert_eq!(parsed, fields, "解析出的 indexed_fields 应匹配");
}

/// 验证 Namespace round-trip（含 indexed_fields）
#[test]
fn encode_namespace_payload_roundtrip_via_decode() {
    let fields = vec!["email".to_string(), "age".to_string()];
    let payload =
        encode_namespace_payload(42, b"people", &fields).expect("Namespace round-trip 编码失败");
    match decode_record(&payload).expect("解码失败") {
        Record::Namespace {
            ns_id,
            name,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 42, "ns_id 应还原");
            assert_eq!(name, b"people", "name 应还原");
            assert_eq!(indexed_fields, fields, "indexed_fields 应还原");
        }
        other => panic!("期望 Namespace 记录，实际: {:?}", other),
    }
}

/// 验证 Namespace round-trip（空 indexed_fields）
#[test]
fn encode_namespace_payload_roundtrip_empty_fields() {
    let payload =
        encode_namespace_payload(5, b"empty", &[]).expect("Namespace 空 round-trip 编码失败");
    match decode_record(&payload).expect("解码失败") {
        Record::Namespace {
            ns_id,
            name,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 5, "ns_id 应还原");
            assert_eq!(name, b"empty", "name 应还原");
            assert!(indexed_fields.is_empty(), "indexed_fields 应为空");
        }
        other => panic!("期望 Namespace 记录，实际: {:?}", other),
    }
}

/// 验证 Namespace name 超长错误路径
#[test]
fn encode_namespace_payload_name_too_long() {
    let too_long_name = vec![0u8; (u16::MAX as usize) + 1];
    let result = encode_namespace_payload(1, &too_long_name, &[]);
    assert!(result.is_err(), "超长 name 应返回错误");
    let msg = format!("{}", result.unwrap_err());
    assert!(
        msg.contains("namespace name too long"),
        "错误消息应包含 'namespace name too long'，实际: {}",
        msg
    );
}

// ── 跨函数综合场景 ───────────────────────────────────────────────────────

/// 验证同一 ns_id 下多种记录类型可以独立编码且 tag 互不冲突
#[test]
fn all_record_types_have_distinct_tags() {
    let insert = encode_insert_payload(1, b"k", b"v", 0, false).unwrap();
    let remove = encode_remove_payload(1, b"k").unwrap();
    let vlog = encode_vlog_insert_payload(1, b"k", 0, 0, 0, 0).unwrap();
    let ns = encode_namespace_payload(1, b"n", &[]).unwrap();

    let tags: Vec<u8> = vec![insert[0], remove[0], vlog[0], ns[0]];
    let unique: std::collections::HashSet<u8> = tags.iter().copied().collect();
    assert_eq!(unique.len(), 4, "四种记录类型的 tag 应互不冲突: {:?}", tags);
    assert_eq!(insert[0], TAG_INSERT);
    assert_eq!(remove[0], TAG_REMOVE);
    assert_eq!(vlog[0], TAG_VLOG_INSERT);
    assert_eq!(ns[0], TAG_NAMESPACE);
}

/// 验证 encode_frame 包裹 Insert payload 后可作为完整帧解码（端到端）
#[test]
fn encode_frame_wraps_insert_payload_end_to_end() {
    let payload = encode_insert_payload(100, b"frame-key", b"frame-value", 1_234_567, false)
        .expect("Insert payload 编码失败");
    let mut frame = Vec::new();
    encode_frame(&mut frame, &payload).expect("帧封装失败");

    // 跳过 MAGIC(4) + payload_len(4)，定位 payload 起始
    let payload_start = 4 + 4;
    let payload_end = frame.len() - 4; // 跳过 CRC
    let extracted_payload = &frame[payload_start..payload_end];
    assert_eq!(
        extracted_payload,
        payload.as_slice(),
        "帧内 payload 应与原始一致"
    );

    // 解码 payload 应得到原始 Insert 记录
    match decode_record(extracted_payload).expect("帧内 payload 解码失败") {
        Record::Insert {
            ns_id,
            key,
            value,
            expires_at,
            ..
        } => {
            assert_eq!(ns_id, 100);
            assert_eq!(key, b"frame-key");
            assert_eq!(value, b"frame-value");
            assert_eq!(expires_at, 1_234_567);
        }
        other => panic!("期望 Insert 记录，实际: {:?}", other),
    }
}
