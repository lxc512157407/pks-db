//! 帧与 payload 编码函数
//!
//! 改进自 emdb format.rs：
//! - ns_id 从 u32 缩减到 u16（65535 命名空间足够）
//! - key_len 从 u32 缩减到 u16（64KB key 足够）
//! - 每条 Insert 记录节省 4 字节
//! - 加密记录预留 nonce+tag 空间

use super::constants::*;

/// 将完整帧写入 buf，返回写入的字节数
pub fn encode_frame(buf: &mut Vec<u8>, payload: &[u8]) {
    let start = buf.len();
    buf.extend_from_slice(&MAGIC.to_le_bytes());
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(payload);
    let crc = crc32fast::hash(&buf[start..]);
    buf.extend_from_slice(&crc.to_le_bytes());
}

/// 编码 Insert payload
pub fn encode_insert_payload(
    ns_id: u16,
    key: &[u8],
    value: &[u8],
    expires_at: u64,
    encrypted: bool,
) -> Vec<u8> {
    let tag = if encrypted {
        TAG_INSERT | TAG_ENCRYPTED_BIT
    } else {
        TAG_INSERT
    };
    let mut buf = Vec::with_capacity(1 + 2 + 2 + key.len() + 4 + value.len() + 8);
    buf.push(tag);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    debug_assert!(
        key.len() <= u16::MAX as usize,
        "key too long: {} bytes",
        key.len()
    );
    buf.extend_from_slice(&(key.len() as u16).to_le_bytes());
    buf.extend_from_slice(key);
    debug_assert!(
        value.len() <= u32::MAX as usize,
        "value too long: {} bytes",
        value.len()
    );
    buf.extend_from_slice(&(value.len() as u32).to_le_bytes());
    buf.extend_from_slice(value);
    buf.extend_from_slice(&expires_at.to_le_bytes());
    buf
}

/// 编码 Remove payload
pub fn encode_remove_payload(ns_id: u16, key: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(1 + 2 + 2 + key.len());
    buf.push(TAG_REMOVE);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    debug_assert!(
        key.len() <= u16::MAX as usize,
        "key too long: {} bytes",
        key.len()
    );
    buf.extend_from_slice(&(key.len() as u16).to_le_bytes());
    buf.extend_from_slice(key);
    buf
}

/// 编码 VLog Insert payload（大 value 被分离到 vLog）
///
/// 布局：[tag:1][ns_id:2][key_len:2][key][vlog_segment:2][vlog_offset:4][vlog_value_len:4][expires_at:8]
pub fn encode_vlog_insert_payload(
    ns_id: u16,
    key: &[u8],
    vlog_segment: u16,
    vlog_offset: u32,
    vlog_value_len: u32,
    expires_at: u64,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(1 + 2 + 2 + key.len() + 2 + 4 + 4 + 8);
    buf.push(TAG_VLOG_INSERT);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    debug_assert!(
        key.len() <= u16::MAX as usize,
        "key too long: {} bytes",
        key.len()
    );
    buf.extend_from_slice(&(key.len() as u16).to_le_bytes());
    buf.extend_from_slice(key);
    buf.extend_from_slice(&vlog_segment.to_le_bytes());
    buf.extend_from_slice(&vlog_offset.to_le_bytes());
    buf.extend_from_slice(&vlog_value_len.to_le_bytes());
    buf.extend_from_slice(&expires_at.to_le_bytes());
    buf
}

/// 编码 Namespace payload
///
/// name 之后可选地追加 indexed_fields 信息：
///   [index_meta_len:2][index_meta_bytes]
/// 其中 index_meta_bytes 是 JSON 编码的 Vec<String>
pub fn encode_namespace_payload(ns_id: u16, name: &[u8], indexed_fields: &[String]) -> Vec<u8> {
    let index_meta = if indexed_fields.is_empty() {
        Vec::new()
    } else {
        serde_json::to_vec(indexed_fields).unwrap_or_else(|e| {
            eprintln!("[pks-db] indexed_fields 序列化失败: {}", e);
            Vec::new()
        })
    };
    let mut buf = Vec::with_capacity(1 + 2 + 2 + name.len() + 2 + index_meta.len());
    buf.push(TAG_NAMESPACE);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    debug_assert!(
        name.len() <= u16::MAX as usize,
        "namespace name too long: {} bytes",
        name.len()
    );
    buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
    buf.extend_from_slice(name);
    debug_assert!(
        index_meta.len() <= u16::MAX as usize,
        "index_meta too long: {} bytes",
        index_meta.len()
    );
    buf.extend_from_slice(&(index_meta.len() as u16).to_le_bytes());
    buf.extend_from_slice(&index_meta);
    buf
}
