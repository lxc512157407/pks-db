//! Bitcask format::encode 模块 AAA 精确断言测试
//!
//! 覆盖 encode_* 的全部可达代码路径（铁律 16/17）：
//! - encode_frame：字节级布局（magic+len+payload+crc32）+ 追加语义 + CRC 正确性
//! - encode_insert_payload：plain/encrypted 布局 + key 超长错误
//! - encode_remove_payload / encode_vlog_insert_payload：布局 + key 超长错误
//! - encode_namespace_payload：空/非空 fields 布局 + name 超长 + index_meta 超长错误
//!
//! 防御性不可达分支（铁律 9/12 诚实标注，不造假覆盖）：
//! - checked_frame_payload_len 的 u32::MAX 溢出（需 >4GB payload）
//! - encode_insert_payload 的 value 超 u32::MAX（需 >4GB value）
//! - encode_namespace_payload 的 serde_json 失败降级（Vec<String> 序列化总成功）

use pks_db::storage::bitcask::format::{FRAME_HEADER_SIZE, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_DELETE, TAG_UPDATE, TAG_REMOVE, TAG_VLOG_INSERT, TAG_NAMESPACE, MAGIC, PAYLOAD_OFFSET};
use pks_db::error::PksError;
use pks_db::storage::bitcask::format::{
    FRAME_HEADER_SIZE, MAGIC, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_NAMESPACE, TAG_REMOVE,
    TAG_VLOG_INSERT, encode_frame, encode_insert_payload, encode_namespace_payload,
    encode_remove_payload, encode_vlog_insert_payload,
};

// ════════════════════════════════════════════════════════════════════════
// encode_frame：字节级布局
// ════════════════════════════════════════════════════════════════════════

/// encode_frame 应写入 magic + len + payload + crc 的完整布局
#[test]
fn encode_frame_writes_complete_layout() {
    // Arrange
    let payload = b"hello";
    let mut buf = Vec::new();

    // Act
    encode_frame(&mut buf, payload).expect("encode_frame 失败");

    // Assert — 布局：magic(4) + len(4) + payload(5) + crc(4) = 17
    assert_eq!(
        buf.len(),
        FRAME_HEADER_SIZE + payload.len() + 4,
        "总长度应含完整帧开销"
    );
    assert_eq!(&buf[0..4], &MAGIC.to_le_bytes(), "前 4 字节应为 MAGIC 小端");
    let len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    assert_eq!(len as usize, payload.len(), "len 字段应为 payload 长度");
    assert_eq!(&buf[8..13], payload, "payload 区应原样写入");
}

/// encode_frame 写入的 CRC 必须等于 crc32(header + payload)
#[test]
fn encode_frame_crc_matches_crc32_of_header_and_payload() {
    // Arrange
    let payload = b"checksum_me";
    let mut buf = Vec::new();

    // Act
    encode_frame(&mut buf, payload).expect("encode_frame 失败");

    // Assert — 尾部 4 字节 CRC 必须等于 crc32(buf[0..len-4])
    let crc_offset = buf.len() - 4;
    let expected_crc = crc32fast::hash(&buf[..crc_offset]);
    let actual_crc = u32::from_le_bytes([
        buf[crc_offset],
        buf[crc_offset + 1],
        buf[crc_offset + 2],
        buf[crc_offset + 3],
    ]);
    assert_eq!(actual_crc, expected_crc, "CRC 必须覆盖 header + payload");
}

/// encode_frame 应追加到现有 buf 末尾（不覆盖已有内容）
#[test]
fn encode_frame_appends_to_existing_buffer() {
    // Arrange — buf 预置 3 字节前缀
    let mut buf = vec![0xAA, 0xBB, 0xCC];

    // Act
    encode_frame(&mut buf, b"x").expect("encode_frame 失败");

    // Assert — 前 3 字节前缀保留，帧从偏移 3 开始
    assert_eq!(&buf[0..3], &[0xAA, 0xBB, 0xCC], "已有内容应保留");
    assert_eq!(&buf[3..7], &MAGIC.to_le_bytes(), "帧 MAGIC 应从偏移 3 开始");
}

/// encode_frame 空 payload 应正确编码（len=0）
#[test]
fn encode_frame_empty_payload() {
    // Arrange
    let mut buf = Vec::new();

    // Act
    encode_frame(&mut buf, b"").expect("encode_frame 失败");

    // Assert — len 字段为 0，总长 = header(8) + crc(4)
    let len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    assert_eq!(len, 0, "空 payload 的 len 应为 0");
    assert_eq!(
        buf.len(),
        FRAME_HEADER_SIZE + 4,
        "空帧总长应为 header + crc"
    );
}

// ════════════════════════════════════════════════════════════════════════
// encode_insert_payload
// ════════════════════════════════════════════════════════════════════════

/// 非加密 Insert 的 tag 应等于 TAG_INSERT（无加密位）
#[test]
fn encode_insert_plain_has_unencrypted_tag() {
    // Arrange + Act
    let payload =
        encode_insert_payload(1, b"k", b"v", 0, false).expect("encode_insert_payload 失败");

    // Assert — 首字节 tag 无加密位
    assert_eq!(payload[0], TAG_INSERT, "非加密 tag 应等于 TAG_INSERT");
    assert_eq!(payload[0] & TAG_ENCRYPTED_BIT, 0, "加密位应为 0");
}

/// 加密 Insert 的 tag 应设置加密位
#[test]
fn encode_insert_encrypted_sets_encrypted_tag() {
    // Arrange + Act
    let payload =
        encode_insert_payload(1, b"k", b"v", 0, true).expect("encode_insert_payload 失败");

    // Assert — 首字节 tag 含加密位
    assert_ne!(payload[0], TAG_INSERT, "加密 tag 应不等于裸 TAG_INSERT");
    assert_eq!(
        payload[0] & TAG_ENCRYPTED_BIT,
        TAG_ENCRYPTED_BIT,
        "加密位应为 1"
    );
    assert_eq!(
        payload[0] & !TAG_ENCRYPTED_BIT,
        TAG_INSERT,
        "去除加密位后应为 TAG_INSERT"
    );
}

/// encode_insert_payload 应按 [tag][ns_id][key_len][key][value_len][value][expires_at] 布局
#[test]
fn encode_insert_payload_byte_layout_is_correct() {
    // Arrange + Act
    let payload = encode_insert_payload(0x1234, b"AB", b"CDEF", 0x1122334455667788, false)
        .expect("encode 失败");

    // Assert — 逐字段验证小端布局
    assert_eq!(payload[0], TAG_INSERT, "tag");
    assert_eq!(
        u16::from_le_bytes([payload[1], payload[2]]),
        0x1234,
        "ns_id 小端"
    );
    assert_eq!(u16::from_le_bytes([payload[3], payload[4]]), 2, "key_len=2");
    assert_eq!(&payload[5..7], b"AB", "key 内容");
    assert_eq!(
        u32::from_le_bytes([payload[7], payload[8], payload[9], payload[10]]),
        4,
        "value_len=4"
    );
    assert_eq!(&payload[11..15], b"CDEF", "value 内容");
    let exp = u64::from_le_bytes(payload[15..23].try_into().unwrap());
    assert_eq!(exp, 0x1122334455667788, "expires_at 小端");
}

/// key 超过 u16::MAX 应返回 ValidationError
#[test]
fn encode_insert_key_too_long_returns_validation_error() {
    // Arrange — 65536 字节 key（超 u16::MAX 一个字节）
    let huge_key = vec![0u8; 1 << 16];

    // Act
    let result = encode_insert_payload(1, &huge_key, b"v", 0, false);

    // Assert
    let err = result.expect_err("超长 key 应返回错误");
    match err {
        PksError::ValidationError(msg) => {
            assert!(
                msg.contains("key too long"),
                "错误消息应含 'key too long'，实际 {msg}"
            );
            assert!(msg.contains("65536"), "错误消息应含实际长度");
        }
        other => panic!("期望 ValidationError，实际 {:?}", other),
    }
}

// ════════════════════════════════════════════════════════════════════════
// encode_remove_payload
// ════════════════════════════════════════════════════════════════════════

/// encode_remove_payload 应按 [tag][ns_id][key_len][key] 布局
#[test]
fn encode_remove_payload_byte_layout_is_correct() {
    // Arrange + Act
    let payload = encode_remove_payload(0x55, b"XYZ").expect("encode 失败");

    // Assert
    assert_eq!(payload[0], TAG_REMOVE, "tag 应为 TAG_REMOVE");
    assert_eq!(u16::from_le_bytes([payload[1], payload[2]]), 0x55, "ns_id");
    assert_eq!(u16::from_le_bytes([payload[3], payload[4]]), 3, "key_len=3");
    assert_eq!(&payload[5..8], b"XYZ", "key 内容");
}

/// encode_remove_payload key 超长应返回 ValidationError
#[test]
fn encode_remove_key_too_long_returns_validation_error() {
    // Arrange
    let huge_key = vec![0u8; 1 << 16];

    // Act
    let err = encode_remove_payload(1, &huge_key).expect_err("应返回错误");

    // Assert
    match err {
        PksError::ValidationError(msg) => {
            assert!(msg.contains("key too long"), "实际 {msg}");
        }
        other => panic!("期望 ValidationError，实际 {:?}", other),
    }
}

// ════════════════════════════════════════════════════════════════════════
// encode_vlog_insert_payload
// ════════════════════════════════════════════════════════════════════════

/// encode_vlog_insert_payload 应含正确 tag 和 vLog 字段布局
#[test]
fn encode_vlog_insert_payload_has_correct_tag_and_layout() {
    // Arrange + Act
    let payload = encode_vlog_insert_payload(1, b"k", 2, 100, 200, 0).expect("encode 失败");

    // Assert
    assert_eq!(payload[0], TAG_VLOG_INSERT, "tag 应为 TAG_VLOG_INSERT");
    // 结构: tag(1)+ns(2)+keylen(2)+key(1)+vlog_seg(2)+vlog_off(4)+vlog_len(4)+exp(8) = 24
    // 偏移: tag=0, ns=1..3, keylen=3..5, key=5..6, vlog_seg=6..8, vlog_off=8..12, ...
    assert_eq!(payload.len(), 24, "VLogInsert 总长应为 24 字节");
    assert_eq!(
        u16::from_le_bytes([payload[6], payload[7]]),
        2,
        "vlog_segment 在偏移 6..8"
    );
    assert_eq!(
        u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]),
        100,
        "vlog_offset 在偏移 8..12"
    );
}

/// encode_vlog_insert_payload key 超长应返回 ValidationError
#[test]
fn encode_vlog_insert_key_too_long_returns_validation_error() {
    // Arrange
    let huge_key = vec![0u8; 1 << 16];

    // Act
    let err = encode_vlog_insert_payload(1, &huge_key, 0, 0, 0, 0).expect_err("应返回错误");

    // Assert
    match err {
        PksError::ValidationError(msg) => assert!(msg.contains("key too long"), "实际 {msg}"),
        other => panic!("期望 ValidationError，实际 {:?}", other),
    }
}

// ════════════════════════════════════════════════════════════════════════
// encode_namespace_payload
// ════════════════════════════════════════════════════════════════════════

/// 空 indexed_fields 时不应追加 meta 区（meta_len=0）
#[test]
fn encode_namespace_empty_fields_has_zero_meta() {
    // Arrange + Act
    let payload = encode_namespace_payload(1, b"ns", &[]).expect("encode 失败");

    // Assert — 结构: tag(1)+ns(2)+name_len(2)+name(2)+meta_len(2) = 9
    assert_eq!(payload[0], TAG_NAMESPACE);
    assert_eq!(
        payload.len(),
        9,
        "空 fields 时总长应为 tag+ns+name_len+name+meta_len(0)"
    );
    let meta_len = u16::from_le_bytes([payload[7], payload[8]]);
    assert_eq!(meta_len, 0, "空 fields 时 meta_len 应为 0");
}

/// 非空 indexed_fields 时应追加 JSON meta 区
#[test]
fn encode_namespace_non_empty_fields_appends_json_meta() {
    // Arrange
    let fields = vec!["a".to_string(), "b".to_string()];

    // Act
    let payload = encode_namespace_payload(1, b"n", &fields).expect("encode 失败");

    // Assert — meta_len > 0 且 meta 区为合法 JSON 数组
    let meta_len = u16::from_le_bytes([payload[6], payload[7]]) as usize;
    assert!(meta_len > 0, "非空 fields 时 meta_len 应 > 0");
    let meta_bytes = &payload[8..8 + meta_len];
    let parsed: Vec<String> =
        serde_json::from_slice(meta_bytes).expect("meta 区应为合法 JSON 数组");
    assert_eq!(parsed, fields, "JSON meta 应精确还原 indexed_fields");
}

/// name 超过 u16::MAX 应返回 ValidationError
#[test]
fn encode_namespace_name_too_long_returns_validation_error() {
    // Arrange
    let huge_name = vec![0u8; 1 << 16];

    // Act
    let err = encode_namespace_payload(1, &huge_name, &[]).expect_err("应返回错误");

    // Assert
    match err {
        PksError::ValidationError(msg) => {
            assert!(msg.contains("namespace name too long"), "实际 {msg}");
        }
        other => panic!("期望 ValidationError，实际 {:?}", other),
    }
}

/// indexed_fields 的 JSON 序列化超过 u16::MAX 应返回 ValidationError（index_meta too long）
#[test]
fn encode_namespace_index_meta_too_long_returns_validation_error() {
    // Arrange — 单个 70000 字节字段名 → JSON 表示 ~70002 字节 > u16::MAX
    let huge_fields = vec!["a".repeat(70_000)];

    // Act — name 短（不超长），但 meta 超 u16::MAX
    let err = encode_namespace_payload(1, b"n", &huge_fields).expect_err("应返回错误");

    // Assert
    match err {
        PksError::ValidationError(msg) => {
            assert!(msg.contains("index_meta too long"), "实际 {msg}");
        }
        other => panic!("期望 ValidationError，实际 {:?}", other),
    }
}
