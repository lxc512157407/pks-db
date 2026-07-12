//! storage/bitcask/format/constants.rs 覆盖率驱动测试
//!
//! 测试目标：帧格式常量和 tag 标记的精确值验证
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言
//!
//! 常量来源：mod constants; → pub use constants::{...} 全部 11 个常量

use pks_db::storage::bitcask::format::{FRAME_HEADER_SIZE, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_DELETE, TAG_UPDATE, TAG_REMOVE, TAG_VLOG_INSERT, TAG_NAMESPACE, MAGIC, PAYLOAD_OFFSET};
use pks_db::storage::bitcask::format::{
    FORMAT_BINCODE, FORMAT_V2, FRAME_CRC_SIZE, FRAME_HEADER_SIZE, FRAME_OVERHEAD, MAGIC,
    PAYLOAD_OFFSET, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_NAMESPACE, TAG_REMOVE, TAG_VLOG_INSERT,
};

// ========================================================================
// 魔数
// ========================================================================

/// MAGIC = 0x504B5301 ("PKS\x01"，小端字节序：\x01SKP)
#[test]
fn magic_is_pks01() {
    assert_eq!(MAGIC, 0x504B5301);
    let bytes = MAGIC.to_le_bytes();
    // 小端：低字节在前 → [0x01, 0x53('S'), 0x4B('K'), 0x50('P')]
    assert_eq!(bytes[0], 0x01, "最低字节应为 \\x01");
    assert_eq!(bytes[1], b'S', "字节1 应为 S");
    assert_eq!(bytes[2], b'K', "字节2 应为 K");
    assert_eq!(bytes[3], b'P', "字节3 应为 P");
}

// ========================================================================
// 帧大小常量
// ========================================================================

/// FRAME_HEADER_SIZE = 8（magic 4 + payload_len 4）
#[test]
fn frame_header_size_is_8() {
    assert_eq!(FRAME_HEADER_SIZE, 8);
}

/// FRAME_CRC_SIZE = 4
#[test]
fn frame_crc_size_is_4() {
    assert_eq!(FRAME_CRC_SIZE, 4);
}

/// FRAME_OVERHEAD = 12（header 8 + crc 4）
#[test]
fn frame_overhead_is_12() {
    assert_eq!(FRAME_OVERHEAD, 12);
    assert_eq!(FRAME_OVERHEAD, FRAME_HEADER_SIZE + FRAME_CRC_SIZE);
}

/// PAYLOAD_OFFSET = 8（等于 FRAME_HEADER_SIZE）
#[test]
fn payload_offset_equals_frame_header_size() {
    assert_eq!(PAYLOAD_OFFSET, 8);
    assert_eq!(PAYLOAD_OFFSET, FRAME_HEADER_SIZE as u64);
}

// ========================================================================
// Tag 常量
// ========================================================================

/// TAG_INSERT = 0x00
#[test]
fn tag_insert_is_0x00() {
    assert_eq!(TAG_INSERT, 0x00);
}

/// TAG_REMOVE = 0x01
#[test]
fn tag_remove_is_0x01() {
    assert_eq!(TAG_REMOVE, 0x01);
}

/// TAG_NAMESPACE = 0x02
#[test]
fn tag_namespace_is_0x02() {
    assert_eq!(TAG_NAMESPACE, 0x02);
}

/// TAG_VLOG_INSERT = 0x03
#[test]
fn tag_vlog_insert_is_0x03() {
    assert_eq!(TAG_VLOG_INSERT, 0x03);
}

/// TAG_ENCRYPTED_BIT = 0x80（bit 7）
#[test]
fn tag_encrypted_bit_is_bit7() {
    assert_eq!(TAG_ENCRYPTED_BIT, 0x80);
    // 验证是 bit 7 且不与普通 tag 低 2 位冲突
    assert_eq!(TAG_ENCRYPTED_BIT & 0x03, 0, "加密位不应与低 2 位 tag 重叠");
}

/// 加密 tag 组合：TAG_INSERT | TAG_ENCRYPTED_BIT
#[test]
fn encrypted_insert_tag_combination() {
    let encrypted_insert = TAG_INSERT | TAG_ENCRYPTED_BIT;
    assert_eq!(encrypted_insert, 0x80);
    // 解密：去除加密位
    assert_eq!(encrypted_insert & !TAG_ENCRYPTED_BIT, TAG_INSERT);
}

/// 加密 tag 组合：TAG_REMOVE | TAG_ENCRYPTED_BIT
#[test]
fn encrypted_remove_tag_combination() {
    let encrypted_remove = TAG_REMOVE | TAG_ENCRYPTED_BIT;
    assert_eq!(encrypted_remove, 0x81);
    assert_eq!(encrypted_remove & !TAG_ENCRYPTED_BIT, TAG_REMOVE);
}

/// 加密 tag 组合：TAG_VLOG_INSERT | TAG_ENCRYPTED_BIT
#[test]
fn encrypted_vlog_insert_tag_combination() {
    let encrypted_vlog = TAG_VLOG_INSERT | TAG_ENCRYPTED_BIT;
    assert_eq!(encrypted_vlog, 0x83);
    assert_eq!(encrypted_vlog & !TAG_ENCRYPTED_BIT, TAG_VLOG_INSERT);
}

// ========================================================================
// Format 标记常量
// ========================================================================

/// FORMAT_BINCODE = 0x01（历史命名，保持兼容）
#[test]
fn format_bincode_is_0x01() {
    assert_eq!(FORMAT_BINCODE, 0x01);
}

/// FORMAT_V2 = 0x02（紧凑格式）
#[test]
fn format_v2_is_0x02() {
    assert_eq!(FORMAT_V2, 0x02);
}

/// FORMAT_BINCODE 和 FORMAT_V2 不冲突，不与 INSERT/REMOVE/VLOG_INSERT tag 冲突
/// 注：FORMAT_V2 (0x02) 与 TAG_NAMESPACE (0x02) 同值，不同上下文使用
#[test]
fn format_tags_are_distinct() {
    assert_ne!(FORMAT_BINCODE, FORMAT_V2);
    // 不与 INSERT/REMOVE/VLOG_INSERT 冲突
    assert_ne!(FORMAT_V2, TAG_INSERT);
    assert_ne!(FORMAT_V2, TAG_REMOVE);
    assert_ne!(FORMAT_V2, TAG_VLOG_INSERT);
    // FORMAT_V2 (0x02) 等于 TAG_NAMESPACE (0x02) — 不同上下文解译
    assert_eq!(FORMAT_V2, TAG_NAMESPACE);
}

// ========================================================================
// 常数关系验证
// ========================================================================

/// 所有普通 tag 值在 [0x00, 0x03] 范围
#[test]
fn normal_tags_in_range() {
    let tags = [TAG_INSERT, TAG_REMOVE, TAG_NAMESPACE, TAG_VLOG_INSERT];
    for (i, &t) in tags.iter().enumerate() {
        assert!(t <= 0x03, "tag[{}] = {:#04x} 应在 0x00-0x03", i, t);
        assert_eq!(t & TAG_ENCRYPTED_BIT, 0, "普通 tag 不应设加密位");
    }
}

/// FRAME_OVERHEAD 与 FRAME_HEADER_SIZE + FRAME_CRC_SIZE 的一致性
#[test]
fn frame_overhead_consistency() {
    // 核心不变量：OVERHEAD = HEADER + CRC
    assert_eq!(
        FRAME_OVERHEAD,
        FRAME_HEADER_SIZE + FRAME_CRC_SIZE,
        "FRAME_OVERHEAD 应恒定等于 HEADER+CRC"
    );
    // 不变量：帧开销是 12
    assert_eq!(FRAME_OVERHEAD, 12);
}
